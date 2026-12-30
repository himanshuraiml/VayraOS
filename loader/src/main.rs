//! Starts VayraOS on a PC. The firmware runs this program from the boot partition; it loads
//! the kernel from there, describes the machine to it (`new_os_hal::boot`), and is gone.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::fmt::Write;
use core::ptr::{addr_of_mut, null_mut};
use core::sync::atomic::{AtomicPtr, Ordering};

use new_os_hal::system::{self, Copy};
use new_os_hal::boot::{self, BootInfo, Region, Screen, MAX_OPTIONS, MAX_REGIONS};
use r_efi::efi;
use r_efi::protocols::{block_io, file, graphics_output, loaded_image, rng, simple_file_system};

mod kernel;

static TABLE: AtomicPtr<efi::SystemTable> = AtomicPtr::new(null_mut());

const PAGE: usize = 4096;
const FOUR_GIB: u64 = 1 << 32;

fn table() -> &'static efi::SystemTable {
    unsafe { &*TABLE.load(Ordering::Relaxed) }
}

fn services() -> &'static efi::BootServices {
    unsafe { &*table().boot_services }
}

struct Heap;

#[global_allocator]
static HEAP: Heap = Heap;

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut at = null_mut();
        // The firmware aligns to 8 bytes; nothing here needs more.
        if layout.align() > 8 || (services().allocate_pool)(efi::LOADER_DATA, layout.size(), &mut at).is_error() {
            return null_mut();
        }
        at.cast()
    }

    unsafe fn dealloc(&self, at: *mut u8, _: Layout) {
        let _ = (services().free_pool)(at.cast());
    }
}

struct Text;

impl Write for Text {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let out = table().con_out;
        for c in s.encode_utf16() {
            let mut text = [c, 0, 0];
            if c == b'\n' as u16 {
                text = [b'\r' as u16, b'\n' as u16, 0];
            }
            let _ = unsafe { ((*out).output_string)(out, text.as_mut_ptr()) };
        }
        Ok(())
    }
}

/// Why VayraOS cannot start, for the person at the screen.
struct Stop(&'static str, efi::Status);

fn check(status: efi::Status, what: &'static str) -> Result<(), Stop> {
    if status.is_error() { Err(Stop(what, status)) } else { Ok(()) }
}

fn protocol<T>(handle: efi::Handle, mut guid: efi::Guid) -> Option<&'static T> {
    let mut at: *mut c_void = null_mut();
    let status = (services().handle_protocol)(handle, &mut guid, &mut at);
    if status.is_error() || at.is_null() { None } else { Some(unsafe { &*at.cast() }) }
}

/// The first device of a kind.
fn find<T>(guid: efi::Guid) -> Option<(efi::Handle, &'static T)> {
    all(guid).into_iter().next()
}

fn all<T>(mut guid: efi::Guid) -> Vec<(efi::Handle, &'static T)> {
    let (mut count, mut handles) = (0, null_mut());
    let status = (services().locate_handle_buffer)(efi::BY_PROTOCOL, &mut guid, null_mut(), &mut count, &mut handles);
    if status.is_error() {
        return Vec::new();
    }
    let all = unsafe { core::slice::from_raw_parts(handles, count) };
    all.iter().filter_map(|h| protocol(*h, guid).map(|p| (*h, p))).collect()
}

/// A part of a drive with a copy of the system.
struct Place {
    device: &'static block_io::Protocol,
    copy: Copy,
    /// First sector of this partition on its drive, or 0 if firmware did not report it.
    first: u64,
}

/// The first sector of a GPT partition on its drive, from its UEFI device path.
fn partition_start(handle: efi::Handle) -> u64 {
    use r_efi::protocols::device_path;
    let Some(path) = protocol::<device_path::Protocol>(handle, device_path::PROTOCOL_GUID) else {
        return 0;
    };
    let mut node = path as *const _ as *const u8;
    // Bound the walk so a broken firmware path cannot loop forever.
    for _ in 0..64 {
        let header = unsafe { core::slice::from_raw_parts(node, 4) };
        let len = u16::from_le_bytes([header[2], header[3]]) as usize;
        if header[0] == 0x7F || len < 4 {
            return 0;
        }
        // Media (4), Hard Drive (1), length >= 42, partition format GPT (2).
        if header[0] == 4 && header[1] == 1 && len >= 42 {
            let hd = unsafe { core::slice::from_raw_parts(node, 42) };
            if hd[40] == 2 {
                return u64::from_le_bytes(hd[8..16].try_into().expect("8 bytes"));
            }
        }
        node = unsafe { node.add(len) };
    }
    0
}

/// Whole pages, because some drives only write to such addresses.
fn buffer(len: usize) -> Result<&'static mut [u8], Stop> {
    let at = pages(len.div_ceil(PAGE), u64::MAX, efi::LOADER_DATA)?;
    Ok(unsafe { core::slice::from_raw_parts_mut(at as *mut u8, len.next_multiple_of(PAGE)) })
}

impl Place {
    /// Those on the drive with this number, as it stands in the options.
    fn all(drive: &str) -> Result<Vec<Self>, Stop> {
        let page = buffer(system::HEAD)?;
        let parts = all::<block_io::Protocol>(block_io::PROTOCOL_GUID).into_iter().filter_map(|(handle, device)| {
            let media = unsafe { &*device.media };
            if !media.logical_partition || !media.media_present || media.block_size != 512 {
                return None;
            }
            read(device, 0, page).ok()?;
            let copy = Copy::decode(page).filter(|c| system::drive_option(&c.drive) == drive)?;
            let room = (media.last_block + 1).saturating_mul(512);
            let first = partition_start(handle);
            (copy.len.checked_add(system::HEAD as u64)? <= room).then_some(Self { device, copy, first })
        });
        Ok(parts.collect())
    }

    /// The system in it, if it is not damaged.
    fn load(&self) -> Result<&'static [u8], Stop> {
        let data = buffer(self.copy.len as usize)?;
        let problem = match read(self.device, system::HEAD as u64 / 512, data) {
            Ok(()) if self.copy.is(&data[..self.copy.len as usize]) => return Ok(&data[..self.copy.len as usize]),
            Ok(()) => Stop("start: the system on the drive is damaged", efi::Status::CRC_ERROR),
            Err(e) => Stop("read the system from the drive", e),
        };
        // The other copy needs the memory. Nothing refers to it any more.
        let _ = (services().free_pages)(data.as_ptr() as u64, data.len() / PAGE);
        Err(problem)
    }

    /// Notes an attempt with a copy that has not worked yet.
    fn note_attempt(&self) {
        if self.copy.works || self.copy.tries == 0 {
            return;
        }
        let Ok(page) = buffer(system::HEAD) else { return };
        page.copy_from_slice(&Copy { tries: self.copy.tries - 1, ..self.copy }.encode());
        let this = self.device as *const _ as *mut block_io::Protocol;
        unsafe {
            let id = (*self.device.media).media_id;
            let _ = (self.device.write_blocks)(this, id, 0, page.len(), page.as_mut_ptr().cast());
            let _ = (self.device.flush_blocks)(this);
        }
    }
}

fn read(device: &block_io::Protocol, first: u64, data: &mut [u8]) -> Result<(), efi::Status> {
    let this = device as *const _ as *mut block_io::Protocol;
    let id = unsafe { (*device.media).media_id };
    // Some firmware fails with large parts.
    for (i, part) in data.chunks_mut(1 << 20).enumerate() {
        let status = (device.read_blocks)(this, id, first + i as u64 * 2048, part.len(), part.as_mut_ptr().cast());
        if status.is_error() {
            return Err(status);
        }
    }
    Ok(())
}

/// The system, which copy it is, and its first sector on the drive: on a USB stick there is
/// only one, as a file.
fn find_system(files: &Files, options: &str) -> Result<(&'static [u8], u32, u64), Stop> {
    let missing = match files.read("\\VayraOS\\kernel") {
        Ok(file) => return Ok((file.leak(), 0, 0)),
        Err(e) => Stop("read the system from the drive", e),
    };
    let copies = Place::all(option(options, "drive").ok_or(missing)?)?;
    let all: Vec<Copy> = copies.iter().map(|p| p.copy).collect();
    let mut problem = Stop("find the system on the drive", efi::Status::NOT_FOUND);
    for i in system::order(&all) {
        copies[i].note_attempt();
        match copies[i].load() {
            Ok(data) => return Ok((data, i as u32 + 1, copies[i].first)),
            Err(e) => problem = e,
        }
    }
    Err(problem)
}

/// What an installation needs, in one piece of memory.
fn package(files: &Files, system: &[u8]) -> Result<(u64, u64), Stop> {
    let loader = files.read("\\EFI\\BOOT\\BOOTX64.EFI").map_err(|s| Stop("read the files for an installation", s))?;
    let system_at = (system::HEAD + loader.len()).next_multiple_of(system::HEAD);
    let all = buffer(system_at + system.len())?;
    all.fill(0);
    let head = system::package_head(loader.len(), system.len());
    all[..head.len()].copy_from_slice(&head);
    all[system::HEAD..][..loader.len()].copy_from_slice(&loader);
    all[system_at..][..system.len()].copy_from_slice(system);
    let start = all.as_ptr() as u64;
    Ok((start, start + all.len() as u64))
}

struct Files(*mut file::Protocol);

impl Files {
    /// The partition that this program came from.
    fn open(image: efi::Handle) -> Result<Self, Stop> {
        let missing = |what| Stop(what, efi::Status::NOT_FOUND);
        let image: &loaded_image::Protocol = protocol(image, loaded_image::PROTOCOL_GUID).ok_or(missing("start"))?;
        let volume: &simple_file_system::Protocol =
            protocol(image.device_handle, simple_file_system::PROTOCOL_GUID).ok_or(missing("open the boot drive"))?;
        let mut root = null_mut();
        let this = volume as *const _ as *mut simple_file_system::Protocol;
        check((volume.open_volume)(this, &mut root), "open the boot drive")?;
        Ok(Self(root))
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, efi::Status> {
        let ok = |s: efi::Status| if s.is_error() { Err(s) } else { Ok(()) };
        let mut name: Vec<u16> = path.encode_utf16().chain([0]).collect();
        unsafe {
            let mut f: *mut file::Protocol = null_mut();
            ok(((*self.0).open)(self.0, &mut f, name.as_mut_ptr(), file::MODE_READ, 0))?;
            // The place after the last byte is the size.
            let mut size = 0;
            ok(((*f).set_position)(f, u64::MAX))?;
            ok(((*f).get_position)(f, &mut size))?;
            ok(((*f).set_position)(f, 0))?;
            let mut data = vec![0u8; size as usize];
            let mut done = 0;
            while done < data.len() {
                // Some firmware fails with large parts.
                let mut part = (data.len() - done).min(1 << 20);
                ok(((*f).read)(f, &mut part, data[done..].as_mut_ptr().cast()))?;
                if part == 0 {
                    return Err(efi::Status::END_OF_FILE);
                }
                done += part;
            }
            let _ = ((*f).close)(f);
            Ok(data)
        }
    }
}

/// `count` pages below `limit`.
fn pages(count: usize, limit: u64, kind: efi::MemoryType) -> Result<u64, Stop> {
    let mut at = limit - 1;
    let status = (services().allocate_pages)(efi::ALLOCATE_MAX_ADDRESS, kind, count, &mut at);
    check(status, "get memory").map(|_| at)
}

/// The value of `name=value` in the options.
fn option<'a>(options: &'a str, name: &str) -> Option<&'a str> {
    options.split_whitespace().find_map(|o| o.strip_prefix(name)?.strip_prefix('='))
}

const ACTIVE_EDID: efi::Guid =
    efi::Guid::from_fields(0xbd8c1056, 0x9f36, 0x44ec, 0x92, 0xa8, &[0xa6, 0x33, 0x7f, 0x81, 0x79, 0x86]);

#[repr(C)]
struct Edid {
    size: u32,
    data: *const u8,
}

/// Chooses the size that the display is made for, or the one in the options.
fn set_screen(options: &str) -> Screen {
    let Some((handle, gop)) = find::<graphics_output::Protocol>(graphics_output::PROTOCOL_GUID) else {
        return Screen::default();
    };
    let this = gop as *const _ as *mut graphics_output::Protocol;
    let wanted = option(options, "screen")
        .and_then(|s| s.split_once('x'))
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .or_else(|| {
            let edid = protocol::<Edid>(handle, ACTIVE_EDID).filter(|e| e.size >= 128 && !e.data.is_null())?;
            boot::preferred_size(unsafe { core::slice::from_raw_parts(edid.data, 128) })
        });
    let usable = |i: &graphics_output::ModeInformation| {
        i.pixel_format == graphics_output::PIXEL_BLUE_GREEN_RED_RESERVED_8_BIT_PER_COLOR
            || i.pixel_format == graphics_output::PIXEL_RED_GREEN_BLUE_RESERVED_8_BIT_PER_COLOR
    };
    unsafe {
        let mode = &*gop.mode;
        for number in 0..mode.max_mode {
            let (mut size, mut info) = (0, null_mut());
            if (gop.query_mode)(this, number, &mut size, &mut info).is_error() {
                continue;
            }
            let info = &*info;
            if wanted == Some((info.horizontal_resolution, info.vertical_resolution)) && usable(info) {
                if number != mode.mode {
                    let _ = (gop.set_mode)(this, number);
                }
                break;
            }
        }
        let mode = &*gop.mode;
        let info = &*mode.info;
        if !usable(info) {
            return Screen::default();
        }
        Screen {
            address: mode.frame_buffer_base,
            width: info.horizontal_resolution,
            height: info.vertical_resolution,
            stride: info.pixels_per_scan_line,
            red_first: (info.pixel_format == graphics_output::PIXEL_RED_GREEN_BLUE_RESERVED_8_BIT_PER_COLOR) as u32,
        }
    }
}

fn acpi() -> u64 {
    const ACPI_1: efi::Guid =
        efi::Guid::from_fields(0xeb9d2d30, 0x2d88, 0x11d3, 0x9a, 0x16, &[0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d]);
    const ACPI_2: efi::Guid =
        efi::Guid::from_fields(0x8868e871, 0xe4f1, 0x11d3, 0xbc, 0x22, &[0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81]);
    let t = table();
    let all = unsafe { core::slice::from_raw_parts(t.configuration_table, t.number_of_table_entries) };
    [ACPI_2, ACPI_1]
        .iter()
        .find_map(|g| all.iter().find(|e| e.vendor_guid == *g))
        .map_or(0, |e| e.vendor_table as u64)
}

fn seed(info: &mut BootInfo) {
    if let Some((_, rng)) = find::<rng::Protocol>(rng::PROTOCOL_GUID) {
        let this = rng as *const _ as *mut rng::Protocol;
        let status = (rng.get_rng)(this, null_mut(), info.seed.len(), info.seed.as_mut_ptr());
        info.has_seed = !status.is_error() as u32;
    }
}

/// Ends the firmware's services and notes which memory is free. Nothing may be allocated,
/// printed or returned after the first attempt.
unsafe fn leave(image: efi::Handle, info: &mut BootInfo, map: &mut [u8]) -> Result<(), efi::Status> {
    let mut status = efi::Status::ABORTED;
    // The first call may change the map; then it has to be read again.
    for _ in 0..4 {
        let (mut size, mut key, mut entry, mut version) = (map.len(), 0, 0, 0);
        status = (services().get_memory_map)(&mut size, map.as_mut_ptr().cast(), &mut key, &mut entry, &mut version);
        if status.is_error() {
            return Err(status);
        }
        status = (services().exit_boot_services)(image, key);
        if !status.is_error() {
            let mut count = 0;
            for at in (0..size).step_by(entry) {
                let d = &*map.as_ptr().add(at).cast::<efi::MemoryDescriptor>();
                let kind = match d.r#type {
                    efi::LOADER_CODE | efi::LOADER_DATA | efi::BOOT_SERVICES_CODE | efi::BOOT_SERVICES_DATA
                    | efi::CONVENTIONAL_MEMORY => boot::USABLE,
                    efi::RUNTIME_SERVICES_CODE | efi::RUNTIME_SERVICES_DATA | efi::ACPI_RECLAIM_MEMORY
                    | efi::ACPI_MEMORY_NVS => boot::FIRMWARE,
                    _ => continue,
                };
                let (start, end) = (d.physical_start, d.physical_start + d.number_of_pages * PAGE as u64);
                count = boot::add_region(&mut info.regions, count, Region { start, end, kind, reserved: 0 });
            }
            info.region_count = count as u32;
            return Ok(());
        }
    }
    Err(status)
}

fn run(image: efi::Handle) -> Result<(), Stop> {
    // The firmware would restart the computer after five minutes.
    let _ = (services().set_watchdog_timer)(0, 0, 0, null_mut());
    let files = Files::open(image)?;
    let options = files.read("\\VayraOS\\options").unwrap_or_default();
    let options = core::str::from_utf8(&options).unwrap_or("").trim();
    let (file, copy, copy_first) = find_system(&files, options)?;
    let broken = Stop("start: the system on the drive is damaged", efi::Status::LOAD_ERROR);
    let Some(kernel) = kernel::Kernel::parse(file) else { return Err(broken) };

    // The kernel begins at a multiple of 2 MiB; this structure follows it.
    let info_at = kernel.size.next_multiple_of(PAGE);
    let whole = info_at + size_of::<BootInfo>().next_multiple_of(PAGE);
    let block = pages((whole + kernel::ALIGN) / PAGE, FOUR_GIB, efi::LOADER_CODE)?;
    let base = block.next_multiple_of(kernel::ALIGN as u64);
    let place = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, whole) };
    place.fill(0);
    let Some(entry) = kernel.place(&mut place[..kernel.size], base) else { return Err(broken) };

    let info = unsafe { &mut *((base + info_at as u64) as *mut BootInfo) };
    info.magic = boot::MAGIC;
    info.kernel = (base, base + whole as u64);
    info.acpi = acpi();
    info.low_page = pages(1, 0xA_0000, efi::LOADER_CODE)?;
    info.regions = [Region { start: 0, end: 0, kind: 0, reserved: 0 }; MAX_REGIONS];
    let len = options.len().min(MAX_OPTIONS);
    info.options[..len].copy_from_slice(&options.as_bytes()[..len]);
    info.options_len = len as u64;
    info.copy = copy;
    info.copy_first = [copy_first as u32, (copy_first >> 32) as u32];
    if options.split_whitespace().any(|o| o == "live") {
        info.package = package(&files, file)?;
    }
    seed(info);
    info.screen = set_screen(options);

    let mut map = vec![0u8; 64 * 1024];
    let status = unsafe { leave(image, info, &mut map) };
    core::mem::forget(map);
    status.map_err(|s| Stop("take over the computer", s))?;
    let start: extern "sysv64" fn(*const BootInfo) -> ! = unsafe { core::mem::transmute(entry) };
    start(info)
}

#[no_mangle]
extern "efiapi" fn efi_main(image: efi::Handle, system: *mut efi::SystemTable) -> efi::Status {
    TABLE.store(system, Ordering::Relaxed);
    let Err(Stop(what, status)) = run(image) else { return efi::Status::SUCCESS };
    let _ = writeln!(Text, "\nVayraOS could not {what}.\n(Error {:#x})\n\nPress any key.", status.as_usize() & 0xFFFF);
    unsafe {
        let input = table().con_in;
        let mut index = 0;
        let mut event = (*input).wait_for_key;
        let _ = (services().wait_for_event)(1, addr_of_mut!(event), &mut index);
    }
    status
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    let _ = writeln!(Text, "\nVayraOS could not start: {info}");
    loop {
        core::hint::spin_loop();
    }
}
