//! A cache of files by key: each entry a folder named by a digest of its key text, holding the
//! text, so a different key with the same digest is a miss.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The folder a tool keeps its cache in: `<the user's cache folder>/<tool>`.
pub fn default_cache_dir(tool: &str) -> Option<PathBuf> {
    let var = |n: &str| {
        std::env::var_os(n)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("XDG_CACHE_HOME")
        .or_else(|| var("HOME").map(|h| h.join(".cache")))
        .or_else(|| var("LOCALAPPDATA"))
        .map(|d| d.join(tool))
}

/// FNV-1a, 64 bits.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The folder name of an entry: a digest of the key text.
pub fn entry_name(key_text: &str) -> String {
    format!("{:016x}", fnv1a(key_text.as_bytes()))
}

/// A folder of the cache, with the text that says what it is for.
pub struct Entry {
    root: PathBuf,
    prefix: String,
    /// The entry's folder, named by a digest of its key.
    pub dir: PathBuf,
    key: String,
    /// How many entries of its kind the cache keeps when one is written: the ones used last.
    keep: usize,
}

impl Entry {
    pub fn new(root: &Path, prefix: &str, key: String, keep: usize) -> Entry {
        Entry {
            root: root.to_owned(),
            prefix: prefix.to_owned(),
            dir: root.join(format!("{prefix}-{}", entry_name(&key))),
            key,
            keep,
        }
    }

    /// The entry's file, if it is there and the entry is for this key; marks the entry used.
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        let key_file = self.dir.join("key.txt");
        let stored = std::fs::read_to_string(&key_file).ok()?;
        let file = self.dir.join(name);
        let hit = stored == self.key && file.is_file();
        if hit {
            let _ = std::fs::File::options()
                .write(true)
                .open(&key_file)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        hit.then_some(file)
    }

    /// Writes the entry's file, under a name of its own until it is whole.
    pub fn put(
        &self,
        name: &str,
        write: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join("key.txt"), &self.key)?;
        let tmp = self.dir.join(format!("{name}.partial"));
        write(&tmp)?;
        std::fs::rename(tmp, self.dir.join(name))?;
        trim(&self.root, &self.prefix, self.keep);
        Ok(())
    }
}

/// The names of the entries to remove so that `keep` are left: all but the last used.
pub fn to_trim(mut entries: Vec<(String, std::time::SystemTime)>, keep: usize) -> Vec<String> {
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
        .into_iter()
        .skip(keep)
        .map(|(name, _)| name)
        .collect()
}

/// Removes the cache's `prefix` entries beyond the `keep` used last (by their key file's time).
pub fn trim(root: &Path, prefix: &str, keep: usize) {
    let entries = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_prefix(prefix)?.strip_prefix('-')?;
            let used = std::fs::metadata(e.path().join("key.txt"))
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            Some((name, used))
        })
        .collect();
    for name in to_trim(entries, keep) {
        let _ = std::fs::remove_dir_all(root.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_cache_keeps_the_entries_used_last() {
        let at = |s: u64| UNIX_EPOCH + Duration::from_secs(s);
        let entries = vec![
            ("pass-b".to_owned(), at(30)),
            ("pass-a".to_owned(), at(10)),
            ("pass-c".to_owned(), at(20)),
        ];
        assert_eq!(to_trim(entries.clone(), 2), ["pass-a"]);
        assert_eq!(to_trim(entries.clone(), 3), Vec::<String>::new());
        assert_eq!(to_trim(entries, 0).len(), 3);
    }

    #[test]
    fn trimming_removes_old_entries_of_one_kind_only() {
        let root = std::env::temp_dir().join(format!("translate-ab-trim-{}", std::process::id()));
        let entries: Vec<Entry> = (0..3)
            .map(|i| Entry::new(&root, "pass", format!("key {i}"), 20))
            .collect();
        for (i, e) in entries.iter().enumerate() {
            e.put("pass.txt", |tmp| std::fs::write(tmp, "x")).unwrap();
            std::fs::File::options()
                .write(true)
                .open(e.dir.join("key.txt"))
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(100 + i as u64))
                .unwrap();
        }
        let exe = Entry::new(&root, "exe", "key exe".into(), 20);
        exe.put("x", |tmp| std::fs::write(tmp, "x")).unwrap();
        // Using the oldest pass makes it the newest.
        assert!(entries[0].file("pass.txt").is_some());
        trim(&root, "pass", 2);
        let kept = [&entries[0], &entries[1], &entries[2], &exe].map(|e| e.dir.exists());
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(kept, [true, false, true, true]);
    }

    #[test]
    fn writing_an_entry_keeps_as_many_as_it_says() {
        let root = std::env::temp_dir().join(format!("translate-ab-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for i in 0..3 {
            let e = Entry::new(&root, "bench", format!("key {i}"), 2);
            e.put("x", |tmp| std::fs::write(tmp, "x")).unwrap();
            std::fs::File::options()
                .write(true)
                .open(e.dir.join("key.txt"))
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(100 + i as u64))
                .unwrap();
        }
        let left = std::fs::read_dir(&root).unwrap().count();
        std::fs::remove_dir_all(&root).unwrap();
        // The third write trimmed to two, before its own time was set: the oldest went.
        assert_eq!(left, 2);
    }

    #[test]
    fn a_different_key_in_the_same_folder_is_a_miss() {
        let root = std::env::temp_dir().join(format!("translate-ab-miss-{}", std::process::id()));
        let e = Entry::new(&root, "exe", "key one".into(), 20);
        e.put("x", |tmp| std::fs::write(tmp, "x")).unwrap();
        let same_folder = Entry {
            key: "key two".into(),
            ..Entry::new(&root, "exe", "key one".into(), 20)
        };
        let (hit, miss) = (e.file("x").is_some(), same_folder.file("x").is_some());
        std::fs::remove_dir_all(&root).unwrap();
        assert!(hit && !miss);
    }

    #[test]
    fn fnv1a_reference_values() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
