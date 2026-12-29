use super::*;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const BASIC: &[u8] = include_bytes!("samples/basic.pdf");
const RED_BLUE_JPG: &[u8] = include_bytes!("samples/red_blue.jpg");

struct Builder {
    objects: Vec<Vec<u8>>,
}

impl Builder {
    fn new() -> Self {
        Self { objects: Vec::new() }
    }

    fn add(&mut self, body: impl Into<Vec<u8>>) -> usize {
        self.objects.push(body.into());
        self.objects.len()
    }

    fn stream(&mut self, dict_inner: &str, data: &[u8]) -> usize {
        let mut obj = format!("<< {dict_inner} /Length {} >>\nstream\n", data.len()).into_bytes();
        obj.extend_from_slice(data);
        obj.extend_from_slice(b"\nendstream");
        self.add(obj)
    }

    fn finish(self, root: usize, extra_trailer: &str) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::with_capacity(self.objects.len() + 1);
        offsets.push(0usize);
        for (i, obj) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(obj);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
        for off in &offsets[1..] {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root {root} 0 R {extra_trailer}>>\nstartxref\n{xref}\n%%EOF\n", offsets.len()).as_bytes());
        out
    }
}

fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    out.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(65535).collect() };
    for (i, chunk) in chunks.iter().enumerate() {
        out.push(if i + 1 == chunks.len() { 1 } else { 0 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16,
        23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
        0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
        0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (slot, word) in m.iter_mut().zip(chunk.chunks_exact(4)) {
            *slot = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s = [0u8; 256];
    for (i, v) in s.iter_mut().enumerate() {
        *v = i as u8;
    }
    let mut j = 0usize;
    for i in 0..256 {
        j = (j + s[i] as usize + key[i % key.len()] as usize) & 255;
        s.swap(i, j);
    }
    let (mut i, mut j) = (0usize, 0usize);
    data.iter()
        .map(|&b| {
            i = (i + 1) & 255;
            j = (j + s[i] as usize) & 255;
            s.swap(i, j);
            b ^ s[(s[i] as usize + s[j] as usize) & 255]
        })
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2 + 2);
    s.push('<');
    for b in bytes {
        s.push_str(&format!("{b:02X}"));
    }
    s.push('>');
    s
}

/// Builds a Standard RC4 V=2 R=3 (128-bit) encrypted one-page PDF with a green rectangle.
fn make_encrypted_pdf(user_pw: &str, owner_pw: &str) -> Vec<u8> {
    const PAD: [u8; 32] = [
        0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E,
        0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
    ];
    let pad = |pw: &str| {
        let mut buf = [0u8; 32];
        let n = pw.len().min(32);
        buf[..n].copy_from_slice(&pw.as_bytes()[..n]);
        buf[n..].copy_from_slice(&PAD[..32 - n]);
        buf
    };
    let perms = -3904i32 as u32;
    let id = b"0123456789abcdef";

    let mut owner_hash = md5(&pad(owner_pw));
    for _ in 0..50 {
        owner_hash = md5(&owner_hash);
    }
    let mut o_val = pad(user_pw).to_vec();
    for round in 0u8..20 {
        let k: Vec<u8> = owner_hash.iter().map(|b| b ^ round).collect();
        o_val = rc4(&k, &o_val);
    }

    let mut key_in = pad(user_pw).to_vec();
    key_in.extend_from_slice(&o_val);
    key_in.extend_from_slice(&perms.to_le_bytes());
    key_in.extend_from_slice(id);
    let mut file_key = md5(&key_in);
    for _ in 0..50 {
        file_key = md5(&file_key);
    }

    let mut u_in = PAD.to_vec();
    u_in.extend_from_slice(id);
    let mut u_val = md5(&u_in).to_vec();
    for round in 0u8..20 {
        let k: Vec<u8> = file_key.iter().map(|b| b ^ round).collect();
        u_val = rc4(&k, &u_val);
    }
    u_val.extend_from_slice(&[0u8; 16]);

    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 80 80] /Contents 4 0 R >>".to_vec());
    // Object 4: content stream encrypted with RC4(MD5(file_key || 4_le[..3] || 0_le[..2])).
    let mut obj_key_in = file_key.to_vec();
    obj_key_in.extend_from_slice(&4u32.to_le_bytes()[..3]);
    obj_key_in.extend_from_slice(&0u16.to_le_bytes());
    let obj_key = md5(&obj_key_in);
    let plain = b"0 1 0 rg 0 0 80 80 re f";
    let enc = rc4(&obj_key, plain);
    let _content = b.stream("", &enc);
    let encrypt = b.add(
        format!(
            "<< /Filter /Standard /V 2 /R 3 /Length 128 /P {} /O {} /U {} >>",
            perms as i32,
            hex(&o_val),
            hex(&u_val)
        )
        .into_bytes(),
    );
    b.finish(catalog, &format!("/Encrypt {encrypt} 0 R /ID [{} {}] ", hex(id), hex(id)))
}

fn pixel(page: &Page, x: usize, y: usize) -> u32 {
    page.pixels[y * page.w + x]
}

fn near(got: u32, want: u32, tol: i32) -> bool {
    got >> 24 == 0xff
        && (0..3).all(|c| {
            let a = ((got >> (c * 8)) & 0xff) as i32;
            let b = ((want >> (c * 8)) & 0xff) as i32;
            (a - b).abs() <= tol
        })
}

fn single_page(media: &str, extra_page: &str, content: &[u8]) -> Vec<u8> {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(format!("<< /Type /Page /Parent 2 0 R /MediaBox {media} {extra_page} /Contents 4 0 R >>").into_bytes());
    let _content = b.stream("", content);
    b.finish(catalog, "")
}

fn make_images_pdf() -> Vec<u8> {
    let flate = zlib_stored(&[0, 255, 0, 255, 255, 0]);
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /Im1 4 0 R /Im2 5 0 R >> >> /Contents 6 0 R >>".to_vec());
    let _im1 = b.stream("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode", &flate);
    let _im2 = b.stream("/Type /XObject /Subtype /Image /Width 64 /Height 32 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode", RED_BLUE_JPG);
    let _content = b.stream("", b"q 100 0 0 50 0 50 cm /Im1 Do Q  q 100 0 0 50 0 0 cm /Im2 Do Q");
    b.finish(catalog, "")
}

fn make_objstm_pdf() -> Vec<u8> {
    let obj1 = b"<< /Type /Catalog /Pages 2 0 R >>";
    let obj2 = b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
    let obj3 = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 4 0 R >>";
    let header = format!("1 0 2 {} 3 {} ", obj1.len() + 1, obj1.len() + obj2.len() + 2);
    let mut stm = header.as_bytes().to_vec();
    let first = stm.len();
    stm.extend_from_slice(obj1);
    stm.push(b'\n');
    stm.extend_from_slice(obj2);
    stm.push(b'\n');
    stm.extend_from_slice(obj3);
    let z_stm = zlib_stored(&stm);

    let content = b"0 1 0 rg 0 0 40 40 re f";
    let mut out = b"%PDF-1.5\n".to_vec();
    let off4 = out.len();
    out.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
    out.extend_from_slice(content);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let off5 = out.len();
    out.extend_from_slice(
        format!("5 0 obj\n<< /Type /ObjStm /N 3 /First {first} /Filter /FlateDecode /Length {} >>\nstream\n", z_stm.len()).as_bytes(),
    );
    out.extend_from_slice(&z_stm);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let off6 = out.len();
    let mut xref_data = Vec::new();
    let mut push_entry = |kind: u8, f2: u32, f3: u16| {
        xref_data.push(kind);
        xref_data.extend_from_slice(&f2.to_be_bytes());
        xref_data.extend_from_slice(&f3.to_be_bytes());
    };
    push_entry(0, 0, 65535);
    push_entry(2, 5, 0);
    push_entry(2, 5, 1);
    push_entry(2, 5, 2);
    push_entry(1, off4 as u32, 0);
    push_entry(1, off5 as u32, 0);
    push_entry(1, off6 as u32, 0);
    let z_xref = zlib_stored(&xref_data);

    out.extend_from_slice(
        format!("6 0 obj\n<< /Type /XRef /Size 7 /Root 1 0 R /W [1 4 2] /Filter /FlateDecode /Length {} >>\nstream\n", z_xref.len()).as_bytes(),
    );
    out.extend_from_slice(&z_xref);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    out.extend_from_slice(format!("startxref\n{off6}\n%%EOF\n").as_bytes());
    out
}

fn make_form_xobject_pdf() -> Vec<u8> {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [2 0 R 3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Resources << /XObject << /Loop 4 0 R >> >> /Contents 5 0 R >>".to_vec());
    let _form = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 40 40] /Resources << /XObject << /Loop 4 0 R >> >>", b"/Loop Do");
    let _content = b.stream("", b"1 0 0 rg 0 0 40 40 re f  /Loop Do");
    b.finish(catalog, "")
}

#[test]
fn text_in_standard_font_leaves_dark_pixels_only_where_placed() {
    let doc = Document::open(BASIC.to_vec(), "").unwrap();
    assert_eq!(doc.len(), 1);
    assert_eq!(doc.size(0), Some((200.0, 100.0)));
    let page = doc.draw(0, 1.0, 200 * 100).unwrap();
    assert_eq!((page.w, page.h), (200, 100));

    // PDF y goes upwards: the red rectangle (10,10)-(50,40) sits in the lower-left (screen y 60..90).
    assert!(near(pixel(&page, 25, 75), 0xff0000, 2), "got {:08x}", pixel(&page, 25, 75));
    // Text "Hello" at PDF (70, 40) baseline is in screen x 70..140, y 35..62.
    let mut dark_in_text = 0usize;
    for y in 35..62 {
        for x in 70..140 {
            let p = pixel(&page, x, y);
            if (p & 0xff) < 100 && ((p >> 8) & 0xff) < 100 && ((p >> 16) & 0xff) < 100 {
                dark_in_text += 1;
            }
        }
    }
    assert!(dark_in_text > 30, "expected dark glyph pixels, got {dark_in_text}");
    // Top-right corner stays white.
    assert_eq!(pixel(&page, 180, 10), 0xffff_ffff);
}

#[test]
fn filled_rectangles_respect_pdf_upward_y_axis() {
    let pdf = single_page(
        "[0 0 100 100]",
        "",
        b"1 0 0 rg 0 0 50 50 re f  0 0 1 rg 50 50 50 50 re f  0 1 0 rg 0 50 50 50 re f",
    );
    let doc = Document::open(pdf, "").unwrap();
    let page = doc.draw(0, 1.0, 100 * 100).unwrap();
    assert!(near(pixel(&page, 25, 25), 0x00ff00, 2), "top-left should be green, got {:08x}", pixel(&page, 25, 25));
    assert!(near(pixel(&page, 75, 25), 0x0000ff, 2), "top-right should be blue, got {:08x}", pixel(&page, 75, 25));
    assert!(near(pixel(&page, 25, 75), 0xff0000, 2), "bottom-left should be red, got {:08x}", pixel(&page, 25, 75));
    assert_eq!(pixel(&page, 75, 75), 0xffff_ffff, "bottom-right should stay white");
}

#[test]
fn rotated_page_swaps_size_and_turns_content() {
    // 100x60 page rotated 90 degrees clockwise becomes 60x100.
    // A red rectangle at PDF (0, 0)-(20, 60) (left strip before rotation) lands on top after CW 90.
    let pdf = single_page("[0 0 100 60]", "/Rotate 90", b"1 0 0 rg 0 0 20 60 re f");
    let doc = Document::open(pdf, "").unwrap();
    assert_eq!(doc.size(0), Some((60.0, 100.0)));
    let page = doc.draw(0, 1.0, 60 * 100).unwrap();
    assert_eq!((page.w, page.h), (60, 100));
    assert!(near(pixel(&page, 30, 10), 0xff0000, 2), "rotated strip should be at top, got {:08x}", pixel(&page, 30, 10));
    assert_eq!(pixel(&page, 30, 80), 0xffff_ffff);
}

#[test]
fn pages_of_different_sizes_are_reported_and_drawn() {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec());
    let _p1 = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Contents 5 0 R >>".to_vec());
    let _p2 = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 50 150] /Contents 6 0 R >>".to_vec());
    let _c1 = b.stream("", b"1 0 0 rg 0 0 120 80 re f");
    let _c2 = b.stream("", b"0 0 1 rg 0 0 50 150 re f");
    let doc = Document::open(b.finish(catalog, ""), "").unwrap();

    assert_eq!(doc.len(), 2);
    assert_eq!(doc.size(0), Some((120.0, 80.0)));
    assert_eq!(doc.size(1), Some((50.0, 150.0)));
    assert_eq!(doc.size(2), None);

    let p0 = doc.draw(0, 0.5, 10_000).unwrap();
    assert_eq!((p0.w, p0.h), (60, 40));
    assert!(near(pixel(&p0, 30, 20), 0xff0000, 2));

    let p1 = doc.draw(1, 0.5, 10_000).unwrap();
    assert_eq!((p1.w, p1.h), (25, 75));
    assert!(near(pixel(&p1, 12, 37), 0x0000ff, 2));
}

#[test]
fn flate_rgb_and_jpeg_images_render_at_the_right_colours() {
    let doc = Document::open(make_images_pdf(), "").unwrap();
    let page = doc.draw(0, 1.0, 100 * 100).unwrap();

    // Top half: Flate RGB (left green, right yellow).
    assert!(near(pixel(&page, 25, 25), 0x00ff00, 4), "got {:08x}", pixel(&page, 25, 25));
    assert!(near(pixel(&page, 75, 25), 0xffff00, 4), "got {:08x}", pixel(&page, 75, 25));
    // Bottom half: JPEG (left red, right blue).
    assert!(near(pixel(&page, 20, 75), 0xff0000, 20), "got {:08x}", pixel(&page, 20, 75));
    assert!(near(pixel(&page, 80, 75), 0x0000ff, 20), "got {:08x}", pixel(&page, 80, 75));

    // Scaled down to exercise the separable Hermite resampler.
    let small = doc.draw(0, 0.25, 1000).unwrap();
    assert_eq!((small.w, small.h), (25, 25));
    assert!(near(pixel(&small, 5, 5), 0x00ff00, 12));
    assert!(near(pixel(&small, 19, 19), 0x0000ff, 24));
}

#[test]
fn cmyk_and_embedded_cjk_cmap_work() {
    use hayro::hayro_interpret::hayro_cmap::{CMapName, load_embedded};

    let pdf = single_page(
        "[0 0 100 20]",
        "",
        b"0 0 0 0 k 0 0 20 20 re f  1 0 0 0 k 20 0 20 20 re f  0 1 0 0 k 40 0 20 20 re f  0 0 1 0 k 60 0 20 20 re f  0 0 0 1 k 80 0 20 20 re f",
    );
    let doc = Document::open(pdf, "").unwrap();
    let page = doc.draw(0, 1.0, 100 * 20).unwrap();
    // Matches the original CGATS001Compat-v2-micro.icc profile via moxcms.
    assert_eq!(pixel(&page, 10, 10), 0xffff_ffff, "white");
    assert!(near(pixel(&page, 30, 10), 0x0000_aeef, 2), "cyan got {:08x}", pixel(&page, 30, 10));
    assert!(near(pixel(&page, 50, 10), 0x00ec_008c, 2), "magenta got {:08x}", pixel(&page, 50, 10));
    assert!(near(pixel(&page, 70, 10), 0x00ff_f200, 2), "yellow got {:08x}", pixel(&page, 70, 10));
    assert!(near(pixel(&page, 90, 10), 0x0023_1f20, 2), "black got {:08x}", pixel(&page, 90, 10));

    let cmap = load_embedded(CMapName::UniGbUcs2H).expect("embedded CJK cmap");
    assert!(cmap.starts_with(b"bcmap"));
}

#[test]
fn transparency_blends_over_background() {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 60 60] /Resources << /ExtGState << /GS1 4 0 R >> >> /Contents 5 0 R >>".to_vec());
    let _gs = b.add(b"<< /Type /ExtGState /ca 0.5 >>".to_vec());
    let _content = b.stream("", b"0 0 1 rg 0 0 60 60 re f  /GS1 gs 1 0 0 rg 10 10 40 40 re f");
    let doc = Document::open(b.finish(catalog, ""), "").unwrap();
    let page = doc.draw(0, 1.0, 60 * 60).unwrap();

    // Outside stays blue; inside is 50% red over blue -> roughly (128, 0, 128).
    assert!(near(pixel(&page, 5, 5), 0x0000ff, 2));
    assert!(near(pixel(&page, 30, 30), 0x800080, 6), "got {:08x}", pixel(&page, 30, 30));
}

#[test]
fn compressed_object_stream_and_xref_stream_are_read() {
    let doc = Document::open(make_objstm_pdf(), "").unwrap();
    assert_eq!(doc.len(), 1);
    let page = doc.draw(0, 1.0, 40 * 40).unwrap();
    assert!(near(pixel(&page, 20, 20), 0x00ff00, 2));
}

#[test]
fn password_protected_files_handle_right_wrong_missing_and_owner_only() {
    let locked = make_encrypted_pdf("userpass", "ownerpass");
    assert!(matches!(Document::open(locked.clone(), ""), Err(Trouble::NeedsPassword)));
    assert!(matches!(Document::open(locked.clone(), "bad"), Err(Trouble::WrongPassword)));

    let by_user = Document::open(locked.clone(), "userpass").unwrap();
    let page = by_user.draw(0, 1.0, 80 * 80).unwrap();
    assert!(near(pixel(&page, 40, 40), 0x00ff00, 2));

    let by_owner = Document::open(locked, "ownerpass").unwrap();
    let page = by_owner.draw(0, 1.0, 80 * 80).unwrap();
    assert!(near(pixel(&page, 40, 40), 0x00ff00, 2));

    // Owner-only password must open with empty password.
    let owner_only = make_encrypted_pdf("", "secret-owner");
    let doc = Document::open(owner_only, "").unwrap();
    let page = doc.draw(0, 1.0, 80 * 80).unwrap();
    assert!(near(pixel(&page, 40, 40), 0x00ff00, 2));
}

#[test]
fn a_file_with_a_broken_xref_table_is_still_read() {
    let mut broken = BASIC.to_vec();
    let marker = b"startxref\n";
    let pos = broken.windows(marker.len()).position(|w| w == marker).unwrap() + marker.len();
    broken[pos..pos + 3].copy_from_slice(b"999");

    let doc = Document::open(broken, "").unwrap();
    let page = doc.draw(0, 1.0, 200 * 100).unwrap();
    assert!(near(pixel(&page, 25, 75), 0xff0000, 2));
}

#[test]
fn self_referencing_page_tree_and_form_xobject_do_no_harm() {
    let doc = Document::open(make_form_xobject_pdf(), "").unwrap();
    assert_eq!(doc.len(), 1);
    let page = doc.draw(0, 1.0, 40 * 40).unwrap();
    assert!(near(pixel(&page, 20, 20), 0xff0000, 2));
}

#[test]
fn gigantic_pages_zero_pages_and_bad_scales_are_rejected() {
    // Zero pages is Damaged.
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec());
    assert!(matches!(Document::open(b.finish(catalog, ""), ""), Err(Trouble::Damaged)));

    // Gigantic MediaBox is refused by most_pixels and u16 limit.
    let huge = single_page("[0 0 100000000 100000000]", "", b"");
    let doc = Document::open(huge, "").unwrap();
    assert!(matches!(doc.draw(0, 1.0, 1_000_000), Err(Trouble::TooLarge)));

    let normal = Document::open(BASIC.to_vec(), "").unwrap();
    assert!(matches!(normal.draw(0, 0.0, 1_000_000), Err(Trouble::TooLarge)));
    assert!(matches!(normal.draw(0, -1.0, 1_000_000), Err(Trouble::TooLarge)));
    assert!(matches!(normal.draw(0, f32::NAN, 1_000_000), Err(Trouble::TooLarge)));
    assert!(matches!(normal.draw(0, f32::INFINITY, 1_000_000), Err(Trouble::TooLarge)));
    assert!(matches!(normal.draw(0, 1.0, 100), Err(Trouble::TooLarge)));
    assert!(matches!(normal.draw(99, 1.0, 1_000_000), Err(Trouble::Damaged)));
}

#[test]
fn a_damaged_file_does_no_harm() {
    let samples = [
        ("basic", BASIC.to_vec(), ""),
        ("images", make_images_pdf(), ""),
        ("encrypted", make_encrypted_pdf("userpass", "ownerpass"), "userpass"),
        ("objstm", make_objstm_pdf(), ""),
        ("form", make_form_xobject_pdf(), ""),
    ];
    let mut rng = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |bound: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng as usize) % bound
    };
    for (_name, sample, password) in &samples {
        for len in 0..=sample.len() {
            if let Ok(doc) = Document::open(sample[..len].to_vec(), password) {
                for p in 0..doc.len().min(2) {
                    let _ = doc.size(p);
                    let _ = doc.draw(p, 0.5, 40_000);
                }
            }
        }
        let mut buf = sample.clone();
        for _ in 0..600 {
            let at = next(buf.len());
            let saved = buf[at];
            buf[at] = next(256) as u8;
            if let Ok(doc) = Document::open(buf.clone(), password) {
                for p in 0..doc.len().min(2) {
                    let _ = doc.size(p);
                    let _ = doc.draw(p, 0.5, 40_000);
                }
            }
            buf[at] = saved;
        }
    }
}

#[test]
fn a_font_that_begins_at_a_gigantic_code_takes_no_memory() {
    let font = "/Resources << /Font << /F << /Type /Font /Subtype /TrueType /BaseFont /Helvetica /FirstChar 4000000000 /LastChar 4000000001 /Widths [500 500] >> >> >>";
    let pdf = single_page("[0 0 60 60]", font, b"0 0 1 rg 0 0 60 30 re f BT /F 20 Tf 5 35 Td (A) Tj ET");
    let page = Document::open(pdf, "").unwrap().draw(0, 1.0, 60 * 60).unwrap();
    assert!(near(pixel(&page, 30, 45), 0x0000ff, 2));
}
