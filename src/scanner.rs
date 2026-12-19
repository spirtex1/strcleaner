//! Движок: поиск файлов-мусора, подсчёт размера и безопасное удаление.
//!
//! Правила безопасности:
//! * символические ссылки и junction-точки никогда не открываются и не удаляются;
//! * корень цели должен быть абсолютным путём и не быть корнем диска;
//! * занятые/защищённые файлы просто пропускаются (считаются в `failed`);
//! * для целей с `min_age` не трогаются свежие файлы и свежие папки.

use crate::categories::{Category, Kind};
use crate::winapi;
use rayon::prelude::*;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use walkdir::WalkDir;

/// Одна папка (или один файл) для очистки.
#[derive(Clone, Debug)]
pub struct Target {
    pub root: PathBuf,
    /// Заходить ли в подпапки.
    pub recursive: bool,
    /// Маски имён файлов (`*` — любая последовательность). Пусто = все файлы.
    pub name_globs: Vec<&'static str>,
    /// Трогать только файлы старше этого возраста. `ZERO` = без ограничения.
    pub min_age: Duration,
}

impl Target {
    pub fn dir(root: impl Into<PathBuf>) -> Self {
        Target {
            root: root.into(),
            recursive: true,
            name_globs: Vec::new(),
            min_age: Duration::ZERO,
        }
    }

    pub fn min_age_hours(mut self, hours: u64) -> Self {
        self.min_age = Duration::from_secs(hours * 3600);
        self
    }

    pub fn globs(mut self, globs: &[&'static str]) -> Self {
        self.name_globs = globs.to_vec();
        self
    }

    pub fn flat(mut self) -> Self {
        self.recursive = false;
        self
    }
}

/// Результат сканирования или очистки.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub bytes: u64,
    /// Сколько файлов не удалось удалить (занят, нет прав).
    pub failed: u64,
}

impl Stats {
    pub fn add(&mut self, other: Stats) {
        self.files += other.files;
        self.bytes += other.bytes;
        self.failed += other.failed;
    }
}

#[derive(Default)]
struct Found {
    files: Vec<(PathBuf, u64)>,
    dirs: Vec<PathBuf>,
}

/// Простое сравнение имени с маской, где `*` — любая последовательность символов.
/// Без учёта регистра (для ASCII-масок, как у файловой системы Windows).
fn glob_match(pattern: &str, name: &str) -> bool {
    let pat = pattern.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == name;
    }
    let first = parts[0];
    let last = parts[parts.len() - 1];
    if !name.starts_with(first) {
        return false;
    }
    let mut pos = first.len();
    for mid in &parts[1..parts.len() - 1] {
        match name[pos..].find(mid) {
            Some(i) => pos += i + mid.len(),
            None => return false,
        }
    }
    name[pos..].ends_with(last)
}

fn old_enough(modified: Option<SystemTime>, min_age: Duration, now: SystemTime) -> bool {
    if min_age.is_zero() {
        return true;
    }
    match modified {
        // Время изменения «в будущем» (duration_since → Err) считаем свежим файлом.
        Some(m) => now.duration_since(m).map(|d| d >= min_age).unwrap_or(false),
        None => false,
    }
}

fn collect(t: &Target, now: SystemTime) -> Found {
    let mut found = Found::default();

    // Защита от пустых/относительных путей и от корня диска («C:\»).
    if !t.root.is_absolute() || t.root.parent().is_none() {
        return found;
    }
    let meta = match fs::symlink_metadata(&t.root) {
        Ok(m) => m,
        Err(_) => return found,
    };
    if meta.file_type().is_symlink() {
        return found;
    }

    // Цель — одиночный файл (например, MEMORY.DMP).
    if meta.is_file() {
        if old_enough(meta.modified().ok(), t.min_age, now) {
            found.files.push((t.root.clone(), meta.len()));
        }
        return found;
    }

    let mut walker = WalkDir::new(&t.root).follow_links(false).min_depth(1);
    if !t.recursive {
        walker = walker.max_depth(1);
    }

    for entry in walker.into_iter().filter_map(Result::ok) {
        let ft = entry.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            // Пустые папки убираем только при полной очистке рекурсивной цели.
            if t.recursive && t.name_globs.is_empty() {
                found.dirs.push(entry.into_path());
            }
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        if !t.name_globs.is_empty() {
            let name = entry.file_name().to_string_lossy();
            if !t.name_globs.iter().any(|g| glob_match(g, &name)) {
                continue;
            }
        }
        let Ok(md) = entry.metadata() else { continue };
        if old_enough(md.modified().ok(), t.min_age, now) {
            found.files.push((entry.into_path(), md.len()));
        }
    }
    found
}

/// Удаляет файл; если мешает атрибут «только чтение» — снимает его и пробует ещё раз.
#[allow(clippy::permissions_set_readonly_false)]
fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let mut perms = fs::metadata(path)?.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                fs::set_permissions(path, perms)?;
                fs::remove_file(path)
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}

/// Сколько мусора в цели (ничего не удаляет).
pub fn scan_target(t: &Target) -> Stats {
    let found = collect(t, SystemTime::now());
    Stats {
        files: found.files.len() as u64,
        bytes: found.files.iter().map(|(_, s)| *s).sum(),
        failed: 0,
    }
}

/// Удаляет мусор в цели и возвращает, сколько реально освободилось.
pub fn clean_target(t: &Target) -> Stats {
    let now = SystemTime::now();
    let found = collect(t, now);

    let stats = found
        .files
        .par_iter()
        .map(|(path, size)| {
            if remove_file(path).is_ok() {
                Stats { files: 1, bytes: *size, failed: 0 }
            } else {
                Stats { files: 0, bytes: 0, failed: 1 }
            }
        })
        .reduce(Stats::default, |mut a, b| {
            a.add(b);
            a
        });
    // Пустые папки: сначала самые глубокие. Непустые remove_dir удалить не даст.
    let mut dirs = found.dirs;
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs {
        if !t.min_age.is_zero() {
            let modified = fs::metadata(&dir).and_then(|m| m.modified()).ok();
            if !old_enough(modified, t.min_age, now) {
                continue;
            }
        }
        let _ = fs::remove_dir(&dir);
    }
    stats
}

/// Сканирование категории целиком.
pub fn scan_category(cat: &Category) -> Stats {
    match &cat.kind {
        Kind::Files(targets) => {
            let mut total = Stats::default();
            for t in targets {
                total.add(scan_target(t));
            }
            total
        }
        Kind::RecycleBin => {
            let (bytes, items) = winapi::recycle_bin_stats();
            Stats { files: items, bytes, failed: 0 }
        }
    }
}

/// Очистка категории целиком.
pub fn clean_category(cat: &Category) -> Stats {
    match &cat.kind {
        Kind::Files(targets) => {
            let mut total = Stats::default();
            for t in targets {
                total.add(clean_target(t));
            }
            total
        }
        Kind::RecycleBin => {
            let before = winapi::recycle_bin_stats();
            if winapi::empty_recycle_bin() {
                Stats { files: before.1, bytes: before.0, failed: 0 }
            } else {
                Stats { files: 0, bytes: 0, failed: before.1.max(1) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::time::Duration;
    use tempfile::tempdir;

    fn write(path: &Path, bytes: usize) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        File::create(path).unwrap().write_all(&vec![b'x'; bytes]).unwrap();
    }

    fn set_age(path: &Path, age: Duration) {
        let f = File::options().write(true).open(path).unwrap();
        f.set_modified(SystemTime::now() - age).unwrap();
    }

    #[test]
    fn glob_basics() {
        assert!(glob_match("*.lnk", "Doc.LNK"));
        assert!(glob_match("thumbcache_*.db", "thumbcache_256.db"));
        assert!(!glob_match("thumbcache_*.db", "thumbcache_256.dbx"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("a*b*c", "aXXcYYb"));
        assert!(glob_match("exact.txt", "EXACT.txt"));
        assert!(!glob_match("ab*ba", "aba"), "префикс и суффикс не должны перекрываться");
    }

    #[test]
    fn scan_counts_and_clean_frees() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("cache");
        write(&root.join("a.bin"), 100);
        write(&root.join("sub/b.bin"), 250);
        write(&root.join("sub/deep/c.bin"), 50);

        let t = Target::dir(&root);
        let s = scan_target(&t);
        assert_eq!((s.files, s.bytes), (3, 400));

        let c = clean_target(&t);
        assert_eq!((c.files, c.bytes, c.failed), (3, 400, 0));

        // Корень остаётся, внутри пусто (в том числе пустые подпапки убраны).
        assert!(root.exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(scan_target(&t), Stats::default());
    }

    #[test]
    fn min_age_keeps_fresh_files_and_dirs() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("temp");
        write(&root.join("old.tmp"), 10);
        write(&root.join("fresh.tmp"), 20);
        write(&root.join("freshdir/inner.tmp"), 30);
        set_age(&root.join("old.tmp"), Duration::from_secs(3 * 24 * 3600));

        let t = Target::dir(&root).min_age_hours(24);
        let s = scan_target(&t);
        assert_eq!((s.files, s.bytes), (1, 10), "считается только старый файл");

        let c = clean_target(&t);
        assert_eq!(c.files, 1);
        assert!(!root.join("old.tmp").exists());
        assert!(root.join("fresh.tmp").exists(), "свежий файл не тронут");
        assert!(root.join("freshdir/inner.tmp").exists(), "свежая папка не тронута");
    }

    #[test]
    fn globs_touch_only_matching_files_and_keep_dirs() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("explorer");
        write(&root.join("thumbcache_32.db"), 7);
        write(&root.join("iconcache_16.db"), 9);
        write(&root.join("important.cfg"), 5);
        fs::create_dir_all(root.join("emptydir")).unwrap();

        let t = Target::dir(&root).globs(&["thumbcache_*.db", "iconcache_*.db"]).flat();
        assert_eq!(scan_target(&t).bytes, 16);
        clean_target(&t);
        assert!(root.join("important.cfg").exists());
        assert!(root.join("emptydir").exists());
        assert!(!root.join("thumbcache_32.db").exists());
    }

    #[test]
    fn single_file_target() {
        let dir = tempdir().unwrap();
        let f = dir.path().join("MEMORY.DMP");
        write(&f, 1234);
        let t = Target::dir(&f);
        assert_eq!(scan_target(&t).bytes, 1234);
        assert_eq!(clean_target(&t).files, 1);
        assert!(!f.exists());
    }

    #[test]
    fn readonly_files_are_removed() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("ro");
        let f = root.join("locked.tmp");
        write(&f, 10);
        let mut p = fs::metadata(&f).unwrap().permissions();
        p.set_readonly(true);
        fs::set_permissions(&f, p).unwrap();
        assert_eq!(clean_target(&Target::dir(&root)).files, 1);
        assert!(!f.exists());
    }

    #[test]
    fn refuses_relative_missing_and_root_paths() {
        assert_eq!(scan_target(&Target::dir("relative/path")), Stats::default());
        assert_eq!(scan_target(&Target::dir("")), Stats::default());
        assert_eq!(scan_target(&Target::dir("/does/not/exist")), Stats::default());
        // Корень файловой системы не должен сканироваться/очищаться никогда.
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        assert_eq!(clean_target(&Target::dir(root)), Stats::default());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed() {
        let dir = tempdir().unwrap();
        let outside = dir.path().join("precious");
        write(&outside.join("keep.txt"), 99);
        let root = dir.path().join("cache");
        write(&root.join("junk.bin"), 1);
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        let c = clean_target(&Target::dir(&root));
        assert_eq!(c.files, 1);
        assert!(outside.join("keep.txt").exists(), "содержимое за ссылкой цело");
    }
}
