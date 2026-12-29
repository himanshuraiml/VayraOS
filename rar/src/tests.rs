use super::*;

struct Bytes(Vec<u8>);

impl Source for Bytes {
    fn size(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&mut self, at: u64) -> Result<Vec<u8>, String> {
        let rest = &self.0[self.0.len().min(at as usize)..];
        Ok(rest[..rest.len().min(100_000)].to_vec())
    }
}

#[derive(Default)]
struct All {
    list: Vec<(String, Vec<u8>)>,
    only_names: bool,
}

impl Sink for All {
    fn begin(&mut self, entry: &Entry) -> Result<bool, String> {
        self.list.push((entry.name.clone() + if entry.is_folder { "/" } else { "" }, Vec::new()));
        Ok(!self.only_names)
    }

    fn data(&mut self, part: &[u8]) -> Result<(), String> {
        self.list.last_mut().unwrap().1.extend_from_slice(part);
        Ok(())
    }

    fn end(&mut self) -> Result<(), String> {
        Ok(())
    }
}

fn all(bytes: &[u8], only_names: bool) -> (Vec<(String, Vec<u8>)>, Result<(), String>) {
    let mut sink = All { only_names, ..All::default() };
    let result = read(&mut Bytes(bytes.to_vec()), &mut sink);
    (sink.list, result)
}

macro_rules! sample {
    ($name:literal) => {
        include_bytes!(concat!("samples/", $name)).as_slice()
    };
}

/// Names, sizes and checksums of all that is in there.
fn sums(bytes: &[u8]) -> Vec<(String, usize, u32)> {
    let (list, result) = all(bytes, false);
    result.unwrap();
    list.into_iter().map(|(name, content)| (name, content.len(), crc::crc32(&content))).collect()
}

fn same(bytes: &[u8], right: &[(&str, usize, u32)]) {
    let right: Vec<_> = right.iter().map(|(name, len, sum)| (name.to_string(), *len, *sum)).collect();
    assert_eq!(sums(bytes), right);
}

const PAGE: (usize, u32) = (20111, 0x5e05a663);
const TEXT: (usize, u32) = (20, 0xbec8a242);

#[test]
fn old_archives_are_read_without_their_links() {
    same(sample!("stored4.rar"), &[("test.txt", TEXT.0, TEXT.1), ("testdir/test.txt", TEXT.0, TEXT.1), ("testdir/", 0, 0), ("testemptydir/", 0, 0)]);
    let page = ("LibarchiveAddingTest.html", PAGE.0, PAGE.1);
    let in_folder = ("testdir/LibarchiveAddingTest.html", PAGE.0, PAGE.1);
    for packed in [sample!("normal4.rar"), sample!("best4.rar")] {
        let list = sums(packed);
        let list: Vec<_> = list.iter().map(|(name, len, sum)| (name.as_str(), *len, *sum)).collect();
        assert!(list.contains(&page) && list.contains(&in_folder), "{list:?}");
    }
}

#[test]
fn new_archives_are_read_also_when_packed_as_one() {
    let list = sums(sample!("solid5.rar"));
    assert_eq!(list.len(), 7);
    assert_eq!(list[0], ("test.bin".into(), 1200, 0x7cca70cd));
    assert_eq!(list[6], ("test6.bin".into(), 4096, 0x36a448ff));
    same(sample!("link5.rar"), &[("file.txt", 5, 0x7d931721), ("dir/", 0, 0)]);
}

#[test]
fn names_have_all_letters() {
    assert_eq!(sums(sample!("unicode5.rar"))[0].0, "👋🌎.txt");
    assert_eq!(sums(sample!("unicode4.rar"))[0].0, "表だよ/新しいフォルダ/新規テキスト ドキュメント.txt");
}

#[test]
fn parts_are_read_one_after_the_other() {
    let parts = [sample!("parts4.part1.rar"), sample!("parts4.part2.rar"), sample!("parts4.part3.rar")];
    same(&parts.concat(), &[("LibarchiveAddingTest.html", PAGE.0, PAGE.1)]);
    assert!(all(&parts[..2].concat(), false).1.is_err());
    // Here no file goes on in the next part.
    let both = sums(&[sample!("stored4.rar"), sample!("unicode4.rar")].concat());
    assert_eq!((both.len(), both[4].0.as_str()), (9, "表だよ/新しいフォルダ/新規テキスト ドキュメント.txt"));
}

#[test]
fn only_names_come_when_no_content_is_wanted() {
    let (list, result) = all(sample!("solid5.rar"), true);
    result.unwrap();
    assert!(list.len() == 7 && list.iter().all(|e| e.1.is_empty()));
    assert_eq!(all(sample!("secret5.rar"), true).1, Ok(()));
}

#[test]
fn passwords_are_not_asked_for_in_vain() {
    for secret in [sample!("secret4.rar"), sample!("secret5.rar"), sample!("secret_names5.rar")] {
        let why = all(secret, false).1.unwrap_err();
        assert!(why.ends_with(SECRET) && !vayra_archive::is_about_password(&why), "{why}");
    }
}

#[test]
fn damage_is_noticed_also_where_nothing_is_packed() {
    for sample in [sample!("stored5.rar"), sample!("stored4.rar")] {
        assert_eq!(all(sample, false).1, Ok(()));
        // In the middle of the content.
        let (list, _) = all(sample, false);
        let content = &list[0].1;
        let at = sample.windows(content.len()).position(|w| w == content).unwrap();
        let mut bytes = sample.to_vec();
        bytes[at + content.len() / 2] ^= 1;
        let (_, result) = all(&bytes, false);
        assert!(result.as_ref().is_err_and(|e| e.contains(&list[0].0)), "{result:?}");
    }
}

#[test]
fn an_error_of_the_disk_is_told_as_it_is() {
    struct Broken;
    impl Source for Broken {
        fn size(&self) -> u64 {
            1000
        }

        fn read(&mut self, _: u64) -> Result<Vec<u8>, String> {
            Err("the disk is broken".into())
        }
    }
    assert_eq!(read(&mut Broken, &mut All::default()), Err("the disk is broken".into()));
    assert!(all(b"", false).1.is_err() && all(&[7; 5000], false).1.is_err());
}

#[test]
fn damaged_archives_come_to_an_end() {
    assert!(all(sample!("loop5.rar"), false).1.is_err());
    let samples = [sample!("stored4.rar"), sample!("unicode4.rar"), sample!("normal4.rar"), sample!("best4.rar"), sample!("solid5.rar"), sample!("link5.rar"), sample!("loop5.rar")];
    let mut random = 1u64;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % below as u64) as usize
    };
    let rounds = std::env::var("RAR_ROUNDS").map_or(300, |n| n.parse().unwrap());
    for _ in 0..rounds {
        for sample in samples {
            let mut bytes = sample.to_vec();
            for _ in 0..next(4) + 1 {
                let at = next(bytes.len());
                bytes[at] = next(256) as u8;
            }
            if next(4) == 0 {
                bytes.truncate(next(bytes.len()));
            }
            let _ = all(&bytes, false);
        }
    }
}

/// Goes through a folder of samples: `RAR_SAMPLES=folder cargo test samples -- --ignored --nocapture`
#[test]
#[ignore]
fn samples() {
    let mut files: Vec<_> = std::fs::read_dir(std::env::var("RAR_SAMPLES").unwrap()).unwrap().map(|f| f.unwrap().path()).collect();
    files.sort();
    for file in files {
        let bytes = std::fs::read(&file).unwrap();
        let (list, result) = all(&bytes, false);
        println!("{} {result:?}", file.file_name().unwrap().to_string_lossy());
        for (name, content) in list {
            println!("    {name} {} {:08x}", content.len(), crc::crc32(&content));
        }
    }
}
