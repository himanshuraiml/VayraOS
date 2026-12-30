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

fn look_str(look: &Look) -> String {
    look.text.iter().collect()
}

fn make_text_pdf(media: &str, extra_page: &str, content: &[u8]) -> Vec<u8> {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(
        format!("<< /Type /Page /Parent 2 0 R /MediaBox {media} {extra_page} /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>").into_bytes(),
    );
    let _font = b.add(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec());
    let _content = b.stream("", content);
    b.finish(catalog, "")
}

fn count_dark(page: &Page, x0: usize, y0: usize, x1: usize, y1: usize) -> usize {
    let mut dark = 0usize;
    for y in y0.min(page.h)..y1.min(page.h) {
        for x in x0.min(page.w)..x1.min(page.w) {
            let p = pixel(page, x, y);
            if (p & 0xff) < 120 && ((p >> 8) & 0xff) < 120 && ((p >> 16) & 0xff) < 120 {
                dark += 1;
            }
        }
    }
    dark
}

#[test]
fn look_extracts_text_spaces_newlines_and_places() {
    let pdf = make_text_pdf("[0 0 200 100]", "", b"BT /F1 12 Tf 10 80 Td (Hi) Tj 24 0 Td (Go) Tj -24 -20 Td (End) Tj ET");
    let doc = Document::open(pdf, "").unwrap();
    let look = doc.look(0).unwrap();
    assert_eq!(look.text.len(), look.places.len());
    assert_eq!(look_str(&look), "Hi Go\nEnd");

    // Synthetic space and newline must have zero width.
    let sp = look.text.iter().position(|&c| c == ' ').unwrap();
    assert_eq!(look.places[sp].x0, look.places[sp].x1);
    let nl = look.text.iter().position(|&c| c == '\n').unwrap();
    assert_eq!(look.places[nl].x0, look.places[nl].x1);

    // First glyph 'H' sits near PDF (10, 80) -> screen top-left y ~ 10..23.
    let h = look.places[0];
    assert!(h.x0 <= h.x1 && h.y0 <= h.y1);
    assert!(h.x0 >= 8.0 && h.x0 <= 12.0, "h.x0={}", h.x0);
    assert!(h.y0 >= 8.0 && h.y1 <= 26.0, "h.y={}..{}", h.y0, h.y1);
}

#[test]
fn look_handles_rotate_90_and_nonzero_crop_box() {
    let pdf = make_text_pdf("[0 0 200 150]", "/CropBox [20 10 120 70] /Rotate 90", b"BT /F1 12 Tf 30 30 Td (A) Tj ET");
    let doc = Document::open(pdf, "").unwrap();
    assert_eq!(doc.size(0), Some((60.0, 100.0)));
    let look = doc.look(0).unwrap();
    assert_eq!(look_str(&look), "A");
    let p = look.places[0];
    assert!(p.x0 <= p.x1 && p.y0 <= p.y1);
    assert!(p.x0 >= 10.0 && p.x1 <= 40.0, "x={}..{}", p.x0, p.x1);
    assert!(p.y0 >= 5.0 && p.y1 <= 30.0, "y={}..{}", p.y0, p.y1);
}

#[test]
fn look_handles_turned_text_invisible_text_and_false_bold() {
    let turned = make_text_pdf("[0 0 200 200]", "", b"BT /F1 12 Tf 0 1 -1 0 50 20 Tm (Hello) Tj 0 -16 Td (World) Tj ET");
    let doc = Document::open(turned, "").unwrap();
    assert_eq!(look_str(&doc.look(0).unwrap()), "Hello\nWorld");

    let invisible = make_text_pdf("[0 0 120 60]", "", b"BT /F1 12 Tf 3 Tr 10 30 Td (OCR) Tj ET");
    let doc = Document::open(invisible, "").unwrap();
    assert_eq!(look_str(&doc.look(0).unwrap()), "OCR");
    let page = doc.draw(0, 1.0, 120 * 60).unwrap();
    assert_eq!(count_dark(&page, 0, 0, page.w, page.h), 0);

    let bold = make_text_pdf("[0 0 120 60]", "", b"BT /F1 12 Tf 1 0 0 1 10 30 Tm (Hi) Tj 1 0 0 1 10.3 30 Tm (Hi) Tj ET");
    let doc = Document::open(bold, "").unwrap();
    assert_eq!(look_str(&doc.look(0).unwrap()), "Hi");
}

#[test]
fn look_extracts_type0_tounicode_and_splits_ligatures() {
    let cmap = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
3 beginbfchar
<0001> <0041>
<0002> <0042>
<0003> <00660069>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end";
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 60] /Resources << /Font << /F1 4 0 R >> >> /Contents 7 0 R >>".to_vec());
    let _f0 = b.add(b"<< /Type /Font /Subtype /Type0 /BaseFont /Helvetica /Encoding /Identity-H /DescendantFonts [5 0 R] /ToUnicode 6 0 R >>".to_vec());
    let _cid = b.add(b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Helvetica /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 600 >>".to_vec());
    let _tu = b.stream("", cmap);
    let _content = b.stream("", b"BT /F1 12 Tf 10 30 Td <000100020003> Tj ET");
    let doc = Document::open(b.finish(catalog, ""), "").unwrap();
    let look = doc.look(0).unwrap();
    assert_eq!(look_str(&look), "ABfi");
    let f = look.places[2];
    let i = look.places[3];
    assert!(f.x0 < f.x1 && i.x0 < i.x1);
    assert!((f.x1 - i.x0).abs() < 0.1, "f={f:?} i={i:?}");
}

#[test]
fn look_extracts_valid_links_and_drops_unsafe_or_hidden_ones() {
    let long_uri = format!("https://example.com/{}", "a".repeat(2005));
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R /Dests << /Old [4 0 R /FitH 60] >> /Names << /Dests 15 0 R >> >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec());
    let _p1 = b.add(
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Annots [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 12 0 R 13 0 R 14 0 R 16 0 R 17 0 R 18 0 R] >>".to_vec(),
    );
    let _p2 = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>".to_vec());
    let _a_http = b.add(b"<< /Type /Annot /Subtype /Link /Rect [0 0 20 10] /A << /S /URI /URI (http://a.example) >> >>".to_vec());
    let _a_https = b.add(b"<< /Type /Annot /Subtype /Link /Rect [20 0 40 10] /A << /S /URI /URI (https://b.example) >> >>".to_vec());
    let _a_mail = b.add(b"<< /Type /Annot /Subtype /Link /Rect [40 0 60 10] /A << /S /URI /URI (mailto:x@y.z) >> >>".to_vec());
    let _a_goto_xyz = b.add(b"<< /Type /Annot /Subtype /Link /Rect [60 0 80 10] /A << /S /GoTo /D [4 0 R /XYZ 0 75 0] >> >>".to_vec());
    let _a_goto_num = b.add(b"<< /Type /Annot /Subtype /Link /Rect [80 0 100 10] /A << /S /GoTo /D [1 /FitH 80] >> >>".to_vec());
    let _a_dest_dict = b.add(b"<< /Type /Annot /Subtype /Link /Rect [100 0 120 10] /Dest /Old >>".to_vec());
    let _a_dest_tree = b.add(b"<< /Type /Annot /Subtype /Link /Rect [120 0 140 10] /A << /S /GoTo /D (Named) >> >>".to_vec());
    let _a_js = b.add(b"<< /Type /Annot /Subtype /Link /Rect [0 20 20 30] /A << /S /JavaScript /JS (alert(1)) >> >>".to_vec());
    let _a_launch = b.add(b"<< /Type /Annot /Subtype /Link /Rect [20 20 40 30] /A << /S /Launch /F (sh) >> >>".to_vec());
    let _a_bad_uri = b.add(b"<< /Type /Annot /Subtype /Link /Rect [40 20 60 30] /A << /S /URI /URI (javascript:alert(1)) >> >>".to_vec());
    // Self-referencing name tree node containing (Named).
    let _tree = b.add(b"<< /Kids [15 0 R] /Names [(Named) [4 0 R /FitH 90]] >>".to_vec());
    let _a_long = b.add(format!("<< /Type /Annot /Subtype /Link /Rect [60 20 80 30] /A << /S /URI /URI ({long_uri}) >> >>").into_bytes());
    let _a_nonascii = b.add(b"<< /Type /Annot /Subtype /Link /Rect [80 20 100 30] /A << /S /URI /URI <687474703A2F2F61C3A4> >> >>".to_vec());
    let _a_hidden = b.add(b"<< /Type /Annot /Subtype /Link /F 2 /Rect [100 20 120 30] /A << /S /URI /URI (https://hidden.example) >> >>".to_vec());

    let doc = Document::open(b.finish(catalog, ""), "").unwrap();
    let links = doc.look(0).unwrap().links;
    assert_eq!(links.len(), 7, "links={links:?}");
    assert_eq!(links[0].to, Target::Web("http://a.example".into()));
    assert_eq!(links[1].to, Target::Web("https://b.example".into()));
    assert_eq!(links[2].to, Target::Web("mailto:x@y.z".into()));
    assert_eq!(links[3].to, Target::Page { page: 1, y: Some(25.0) });
    assert_eq!(links[4].to, Target::Page { page: 1, y: Some(20.0) });
    assert_eq!(links[5].to, Target::Page { page: 1, y: Some(40.0) });
    assert_eq!(links[6].to, Target::Page { page: 1, y: Some(10.0) });
}

fn make_text_form_pdf(extra_field: &str) -> (Vec<u8>, u32) {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R /AcroForm 5 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Annots [6 0 R] /Contents 4 0 R >>".to_vec());
    let _content = b.stream("", b"1 0 0 rg 10 10 30 30 re f");
    let _acro = b.add(b"<< /Fields [6 0 R] /NeedAppearances true /DA (/Helv 12 Tf 0 g) >>".to_vec());
    let field = b.add(
        format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [60 40 180 70] /P 3 0 R {extra_field} >>").into_bytes(),
    );
    (b.finish(catalog, ""), field as u32)
}

#[test]
fn filling_a_text_field_updates_value_and_draws_only_inside_the_field() {
    let (pdf, id) = make_text_form_pdf("");
    let doc = Document::open(pdf.clone(), "").unwrap();
    let before = doc.draw(0, 1.0, 200 * 100).unwrap();

    let tail = doc.fill(&[(id, Entry::Text("Hello".into()))]).unwrap();
    assert!(tail.starts_with(b"\n"));
    let mut filled = pdf;
    filled.extend_from_slice(&tail);

    let doc2 = Document::open(filled.clone(), "").unwrap();
    let fields = doc2.look(0).unwrap().fields;
    assert_eq!(fields.len(), 1);
    assert!(matches!(&fields[0].kind, Kind::Text { value, .. } if value == "Hello"));

    let after = doc2.draw(0, 1.0, 200 * 100).unwrap();
    // Inside widget [60, 40, 180, 70] -> screen y 30..60.
    assert!(count_dark(&after, 60, 30, 180, 60) > 15);
    // Rest of page stays identical.
    assert!(near(pixel(&after, 20, 75), 0xff0000, 2));
    assert_eq!(pixel(&after, 10, 10), pixel(&before, 10, 10));
    assert_eq!(count_dark(&after, 50, 0, 200, 28), 0);

    // Fill a second time on top of the incremental update.
    let tail2 = doc2.fill(&[(id, Entry::Text("World".into()))]).unwrap();
    filled.extend_from_slice(&tail2);
    let doc3 = Document::open(filled, "").unwrap();
    let fields3 = doc3.look(0).unwrap().fields;
    assert!(matches!(&fields3[0].kind, Kind::Text { value, .. } if value == "World"));
}

#[test]
fn filling_umlauts_cyrillic_and_comb_field_works() {
    let (pdf, id) = make_text_form_pdf("");
    let doc = Document::open(pdf.clone(), "").unwrap();
    let tail = doc.fill(&[(id, Entry::Text("äöü Привет".into()))]).unwrap();
    let mut filled = pdf;
    filled.extend_from_slice(&tail);
    let doc2 = Document::open(filled, "").unwrap();
    assert!(matches!(&doc2.look(0).unwrap().fields[0].kind, Kind::Text { value, .. } if value == "äöü Привет"));

    let (comb_pdf, cid) = make_text_form_pdf("/Ff 16777216 /MaxLen 4");
    let cdoc = Document::open(comb_pdf.clone(), "").unwrap();
    let ctail = cdoc.fill(&[(cid, Entry::Text("ABCDEF".into()))]).unwrap();
    let mut cfilled = comb_pdf;
    cfilled.extend_from_slice(&ctail);
    let cdoc2 = Document::open(cfilled, "").unwrap();
    assert!(matches!(&cdoc2.look(0).unwrap().fields[0].kind, Kind::Text { value, most: Some(4), .. } if value == "ABCD"));
}

#[test]
fn forms_support_inheritance_cycles_xfa_check_radio_and_choice() {
    // XFA without /Fields exposes no fields.
    let mut bx = Builder::new();
    let cat = bx.add(b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /XFA [] >> >>".to_vec());
    let _pgs = bx.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _pg = bx.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Annots [4 0 R] >>".to_vec());
    let _w = bx.add(b"<< /Type /Annot /Subtype /Widget /FT /Tx /Rect [10 10 50 30] >>".to_vec());
    assert!(Document::open(bx.finish(cat, ""), "").unwrap().look(0).unwrap().fields.is_empty());

    // Parent/Kids with inheritance, cycle, pushbutton omitted, check, radio group, choice.
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Annots [6 0 R 7 0 R 9 0 R 10 0 R 11 0 R 12 0 R] >>".to_vec());
    let _acro = b.add(b"<< /Fields [5 0 R 8 0 R 11 0 R 12 0 R] >>".to_vec());
    let _parent_tx = b.add(b"<< /FT /Tx /T (group) /Kids [6 0 R 5 0 R] /V (init) >>".to_vec());
    let w_tx = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 5 0 R /T (item) /Rect [10 100 100 120] >>".to_vec()) as u32;
    let w_chk = b.add(b"<< /Type /Annot /Subtype /Widget /FT /Btn /T (ok) /Rect [10 70 30 90] >>".to_vec()) as u32;
    let _radio_grp = b.add(b"<< /FT /Btn /Ff 32768 /T (rad) /Kids [9 0 R 10 0 R] >>".to_vec());
    let w_r1 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [10 40 30 60] /AP << /N << /A 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let w_r2 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 8 0 R /Rect [40 40 60 60] /AP << /N << /B 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let w_ch = b.add(b"<< /Type /Annot /Subtype /Widget /FT /Ch /T (pick) /Opt [(v1) (v2)] /Rect [10 10 100 30] >>".to_vec()) as u32;
    let _w_push = b.add(b"<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (btn) /Rect [120 10 160 30] >>".to_vec());
    let _ap_on = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"0 G 2 2 16 16 re S");
    let _ap_off = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"");
    let pdf = b.finish(catalog, "");

    let doc = Document::open(pdf.clone(), "").unwrap();
    let fields = doc.look(0).unwrap().fields;
    assert_eq!(fields.len(), 5, "pushbutton must be omitted: {fields:?}");
    assert_eq!(fields[0].name, "group.item");
    assert!(matches!(&fields[0].kind, Kind::Text { value, .. } if value == "init"));

    let tail = doc
        .fill(&[
            (w_chk, Entry::On(true)),
            (w_r2, Entry::On(true)),
            (w_ch, Entry::Choose(1)),
            (w_tx, Entry::Text("done".into())),
        ])
        .unwrap();
    let mut filled = pdf;
    filled.extend_from_slice(&tail);
    let doc2 = Document::open(filled, "").unwrap();
    let f2 = doc2.look(0).unwrap().fields;
    assert!(f2.iter().any(|f| f.id == w_chk && matches!(f.kind, Kind::Check { on: true })));
    assert!(f2.iter().any(|f| f.id == w_r1 && matches!(f.kind, Kind::Radio { on: false })));
    assert!(f2.iter().any(|f| f.id == w_r2 && matches!(f.kind, Kind::Radio { on: true })));
    assert!(f2.iter().any(|f| f.id == w_ch && matches!(&f.kind, Kind::Choice { chosen: Some(1), value, .. } if value == "v2")));
    assert!(f2.iter().any(|f| f.id == w_tx && matches!(&f.kind, Kind::Text { value, .. } if value == "done")));
}

#[test]
fn fill_rejects_locked_signed_readonly_and_missing_startxref() {
    let locked = Document::open(make_encrypted_pdf("u", "o"), "u").unwrap();
    assert_eq!(locked.fill(&[]), Err(NoFill::Locked));

    let mut bs = Builder::new();
    let cat = bs.add(b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /SigFlags 2 /Fields [] >> >>".to_vec());
    let _pgs = bs.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _pg = bs.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 80 80] >>".to_vec());
    let signed = Document::open(bs.finish(cat, ""), "").unwrap();
    assert_eq!(signed.fill(&[]), Err(NoFill::Signed));

    let (ro_pdf, ro_id) = make_text_form_pdf("/Ff 1");
    let ro = Document::open(ro_pdf, "").unwrap();
    assert_eq!(ro.fill(&[(ro_id, Entry::Text("x".into()))]), Err(NoFill::ReadOnly));

    let mut broken = make_text_form_pdf("").0;
    let marker = b"startxref\n";
    let pos = broken.windows(marker.len()).position(|w| w == marker).unwrap() + marker.len();
    broken[pos..pos + 3].copy_from_slice(b"999");
    let bad = Document::open(broken, "").unwrap();
    assert_eq!(bad.fill(&[]), Err(NoFill::Damaged));
}

#[test]
fn a_bracket_that_closes_nothing_does_not_stop_filling_for_ever() {
    let (data, id) = make_text_form_pdf("");
    let at = data.windows(10).rposition(|w| w == b"trailer\n<<").unwrap() + 10;
    for stray in [" /X [ > ]", " /X << ) >>", " /X }", " /X ]"] {
        let mut bad = data.clone();
        bad.splice(at..at, stray.bytes());
        if let Ok(doc) = Document::open(bad, "") {
            let _ = doc.fill(&[(id, Entry::Text("x".into()))]);
        }
    }
}

#[test]
fn a_signature_behind_too_many_or_too_deep_fields_is_not_overlooked() {
    let (data, id) = make_text_form_pdf("");
    let signature = "<< /FT /Sig /T (s) /V << /Type /Sig >> >>";
    let deep = format!("{}{signature}{}", "<< /T (n) /Kids [".repeat(40), "] >>".repeat(40));
    let many = format!("{signature} {}", "<< /FT /Tx >> ".repeat(10_001));
    // Something that cannot be read must not hide what comes after it.
    let broken = format!("<< /T (a) >> <zz /T> {signature}");
    let nowhere = String::from("99 0 R ");
    for fields in [String::from(signature), deep, many, broken, nowhere] {
        let at = data.windows(9).position(|w| w == b"/Fields [").unwrap() + 9;
        let mut signed = data.clone();
        signed.splice(at..at, fields.bytes());
        // The table at the end must fit again.
        let xref = signed.windows(5).rposition(|w| w == b"\nxref").unwrap() + 1;
        let from = signed.windows(10).rposition(|w| w == b"startxref\n").unwrap() + 10;
        signed.truncate(from);
        signed.extend_from_slice(format!("{xref}\n%%EOF\n").as_bytes());
        let doc = Document::open(signed, "").unwrap();
        assert!(doc.form_lock().is_some(), "{}", &fields[..fields.len().min(80)]);
        assert!(doc.fill(&[(id, Entry::Text("x".into()))]).is_err());
    }
}

#[test]
fn filling_a_file_with_xref_stream_writes_an_xref_stream() {
    let obj1 = b"<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>";
    let obj2 = b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>";
    let obj3 = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 60] /Annots [5 0 R] >>";
    let header = format!("1 0 2 {} 3 {} ", obj1.len() + 1, obj1.len() + obj2.len() + 2);
    let mut stm = header.as_bytes().to_vec();
    let first = stm.len();
    stm.extend_from_slice(obj1);
    stm.push(b'\n');
    stm.extend_from_slice(obj2);
    stm.push(b'\n');
    stm.extend_from_slice(obj3);
    let z_stm = zlib_stored(&stm);

    let mut out = b"%PDF-1.5\n".to_vec();
    let off4 = out.len();
    out.extend_from_slice(b"4 0 obj\n<< /Fields [5 0 R] >>\nendobj\n");
    let off5 = out.len();
    out.extend_from_slice(b"5 0 obj\n<< /Type /Annot /Subtype /Widget /FT /Tx /T (f) /Rect [10 10 110 40] >>\nendobj\n");
    let off6 = out.len();
    out.extend_from_slice(
        format!("6 0 obj\n<< /Type /ObjStm /N 3 /First {first} /Filter /FlateDecode /Length {} >>\nstream\n", z_stm.len()).as_bytes(),
    );
    out.extend_from_slice(&z_stm);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let off7 = out.len();
    let mut xref_data = Vec::new();
    let mut push = |kind: u8, f2: u32, f3: u16| {
        xref_data.push(kind);
        xref_data.extend_from_slice(&f2.to_be_bytes());
        xref_data.extend_from_slice(&f3.to_be_bytes());
    };
    push(0, 0, 65535);
    push(2, 6, 0);
    push(2, 6, 1);
    push(2, 6, 2);
    push(1, off4 as u32, 0);
    push(1, off5 as u32, 0);
    push(1, off6 as u32, 0);
    push(1, off7 as u32, 0);
    let z_xref = zlib_stored(&xref_data);

    out.extend_from_slice(
        format!("7 0 obj\n<< /Type /XRef /Size 8 /Root 1 0 R /W [1 4 2] /Filter /FlateDecode /Length {} >>\nstream\n", z_xref.len()).as_bytes(),
    );
    out.extend_from_slice(&z_xref);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    out.extend_from_slice(format!("startxref\n{off7}\n%%EOF\n").as_bytes());

    let doc = Document::open(out.clone(), "").unwrap();
    let tail = doc.fill(&[(5, Entry::Text("Stream!".into()))]).unwrap();
    assert!(tail.windows(11).any(|w| w == b"/Type /XRef"));
    out.extend_from_slice(&tail);
    let doc2 = Document::open(out, "").unwrap();
    assert!(matches!(&doc2.look(0).unwrap().fields[0].kind, Kind::Text { value, .. } if value == "Stream!"));
}

#[test]
fn damaged_files_do_no_harm_during_look_and_fill() {
    let form = make_text_form_pdf("").0;
    let samples = [
        BASIC.to_vec(),
        make_encrypted_pdf("u", "o"),
        form,
    ];
    let mut rng = 0x517c_c1b7_2722_0a95_u64;
    let mut next = |bound: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng as usize) % bound
    };
    for sample in &samples {
        let mut buf = sample.clone();
        for _ in 0..300 {
            let at = next(buf.len());
            let saved = buf[at];
            buf[at] = next(256) as u8;
            if let Ok(doc) = Document::open(buf.clone(), "u") {
                for p in 0..doc.len().min(2) {
                    if let Ok(look) = doc.look(p) {
                        for f in look.fields.iter().take(4) {
                            let entry = match f.kind {
                                Kind::Text { .. } => Entry::Text("x".into()),
                                Kind::Check { .. } | Kind::Radio { .. } => Entry::On(true),
                                Kind::Choice { .. } => Entry::Choose(0),
                            };
                            let _ = doc.fill(&[(f.id, entry)]);
                        }
                    }
                }
            }
            buf[at] = saved;
        }
    }
}

#[test]
fn skewed_text_stays_on_one_line() {
    // Horizontal baseline with heavy shear (c = 0.5) must not break inside the word.
    let pdf = make_text_pdf("[0 0 200 100]", "", b"BT /F1 12 Tf 1 0 0.5 1 20 40 Tm (Skewed) Tj ET");
    let doc = Document::open(pdf, "").unwrap();
    let look = doc.look(0).unwrap();
    assert_eq!(look_str(&look), "Skewed");
}

#[test]
fn type3_font_without_tounicode_uses_ascii_codes_and_font_matrix() {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Resources << /Font << /T3 4 0 R >> >> /Contents 8 0 R >>".to_vec());
    let _f = b.add(
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 100 100] /FontMatrix [0.01 0 0 0.01 0 0] /CharProcs << /gA 5 0 R /gB 6 0 R >> /Encoding << /Type /Encoding /Differences [65 /gA /gB] >> /FirstChar 65 /LastChar 66 /Widths [60 70] >>".to_vec(),
    );
    let _ga = b.stream("", b"60 0 d0 0 0 50 70 re f");
    let _gb = b.stream("", b"70 0 d0 0 0 60 70 re f");
    let _pad = b.add(b"<< >>".to_vec());
    let _content = b.stream("", b"BT /T3 20 Tf 10 30 Td (AB) Tj ET");
    let doc = Document::open(b.finish(catalog, ""), "").unwrap();
    let look = doc.look(0).unwrap();
    assert_eq!(look_str(&look), "AB");
    let a = look.places[0];
    let b_p = look.places[1];
    assert!(a.x0 >= 8.0 && a.x0 <= 12.0, "a={a:?}");
    // Width 60 * FontMatrix 0.01 * size 20 = 12 points.
    assert!((a.x1 - a.x0 - 12.0).abs() < 1.0, "a={a:?}");
    assert!((b_p.x1 - b_p.x0 - 14.0).abs() < 1.0, "b={b_p:?}");
}

#[test]
fn radio_kids_that_repeat_ft_still_share_their_parent_field() {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Annots [6 0 R 7 0 R] >>".to_vec());
    let _acro = b.add(b"<< /Fields [5 0 R] >>".to_vec());
    let _grp = b.add(b"<< /FT /Btn /Ff 32768 /T (choice) /Kids [6 0 R 7 0 R] >>".to_vec());
    let r1 = b.add(b"<< /Type /Annot /Subtype /Widget /FT /Btn /Parent 5 0 R /Rect [10 10 30 30] /AP << /N << /One 8 0 R /Off 9 0 R >> >> >>".to_vec()) as u32;
    let r2 = b.add(b"<< /Type /Annot /Subtype /Widget /FT /Btn /Parent 5 0 R /Rect [40 10 60 30] /AP << /N << /Two 8 0 R /Off 9 0 R >> >> >>".to_vec()) as u32;
    let _on = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"0 G 2 2 16 16 re S");
    let _off = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"");
    let pdf = b.finish(catalog, "");
    let doc = Document::open(pdf.clone(), "").unwrap();
    let t1 = doc.fill(&[(r1, Entry::On(true))]).unwrap();
    let mut f1 = pdf.clone();
    f1.extend_from_slice(&t1);
    let doc1 = Document::open(f1.clone(), "").unwrap();
    let t2 = doc1.fill(&[(r2, Entry::On(true))]).unwrap();
    let mut f2 = f1;
    f2.extend_from_slice(&t2);
    let doc2 = Document::open(f2, "").unwrap();
    let fields = doc2.look(0).unwrap().fields;
    assert!(fields.iter().any(|f| f.id == r1 && matches!(f.kind, Kind::Radio { on: false })));
    assert!(fields.iter().any(|f| f.id == r2 && matches!(f.kind, Kind::Radio { on: true })));
}

#[test]
fn check_widgets_and_radios_in_unison_toggle_same_on_state_together() {
    let mut b = Builder::new();
    let catalog = b.add(b"<< /Type /Catalog /Pages 2 0 R /AcroForm 4 0 R >>".to_vec());
    let _pages = b.add(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    let _page = b.add(b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 160 80] /Annots [6 0 R 7 0 R 8 0 R 10 0 R 11 0 R 12 0 R] >>".to_vec());
    let _acro = b.add(b"<< /Fields [5 0 R 9 0 R] >>".to_vec());
    let _chk = b.add(b"<< /FT /Btn /T (agree) /Kids [6 0 R 7 0 R 8 0 R] >>".to_vec());
    let c1 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [10 40 30 60] /AP << /N << /Yes 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let c2 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [40 40 60 60] /AP << /N << /Yes 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let c3 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 5 0 R /Rect [70 40 90 60] /AP << /N << /Other 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    // Radio + RadiosInUnison = (1 << 15) | (1 << 25) = 33587200.
    let _rad = b.add(b"<< /FT /Btn /Ff 33587200 /T (uni) /Kids [10 0 R 11 0 R 12 0 R] >>".to_vec());
    let u1 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 9 0 R /Rect [10 10 30 30] /AP << /N << /A 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let u2 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 9 0 R /Rect [40 10 60 30] /AP << /N << /A 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let u3 = b.add(b"<< /Type /Annot /Subtype /Widget /Parent 9 0 R /Rect [70 10 90 30] /AP << /N << /B 13 0 R /Off 14 0 R >> >> >>".to_vec()) as u32;
    let _on = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"0 G 2 2 16 16 re S");
    let _off = b.stream("/Type /XObject /Subtype /Form /BBox [0 0 20 20]", b"");
    let pdf = b.finish(catalog, "");
    let doc = Document::open(pdf.clone(), "").unwrap();
    let tail = doc.fill(&[(c1, Entry::On(true)), (u1, Entry::On(true))]).unwrap();
    let mut filled = pdf;
    filled.extend_from_slice(&tail);
    let doc2 = Document::open(filled, "").unwrap();
    let fields = doc2.look(0).unwrap().fields;
    assert!(fields.iter().any(|f| f.id == c1 && matches!(f.kind, Kind::Check { on: true })));
    assert!(fields.iter().any(|f| f.id == c2 && matches!(f.kind, Kind::Check { on: true })));
    assert!(fields.iter().any(|f| f.id == c3 && matches!(f.kind, Kind::Check { on: false })));
    assert!(fields.iter().any(|f| f.id == u1 && matches!(f.kind, Kind::Radio { on: true })));
    assert!(fields.iter().any(|f| f.id == u2 && matches!(f.kind, Kind::Radio { on: true })));
    assert!(fields.iter().any(|f| f.id == u3 && matches!(f.kind, Kind::Radio { on: false })));
}
