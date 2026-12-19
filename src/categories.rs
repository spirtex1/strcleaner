//! Каталог категорий мусора: что чистим и где это лежит.
//!
//! Пути строятся от структуры [`Env`], а не напрямую из переменных окружения —
//! так каталог можно проверять в тестах на поддельном дереве папок.

use crate::scanner::Target;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    System,
    Browsers,
    Apps,
    Privacy,
}

impl Group {
    pub const ALL: [Group; 4] = [Group::System, Group::Browsers, Group::Apps, Group::Privacy];

    pub fn title(self) -> &'static str {
        match self {
            Group::System => "Windows",
            Group::Browsers => "Браузеры",
            Group::Apps => "Приложения",
            Group::Privacy => "Приватность",
        }
    }
}

pub enum Kind {
    Files(Vec<Target>),
    RecycleBin,
}

pub struct Category {
    pub id: &'static str,
    pub name: &'static str,
    pub hint: &'static str,
    pub group: Group,
    pub needs_admin: bool,
    pub default_on: bool,
    pub kind: Kind,
}

impl Category {
    /// Есть ли что-то из этого на компьютере (чтобы не показывать чужие браузеры).
    pub fn present(&self) -> bool {
        match &self.kind {
            Kind::Files(targets) => targets.iter().any(|t| t.root.exists()),
            Kind::RecycleBin => cfg!(windows),
        }
    }
}

/// Системные папки, от которых строятся все пути.
#[derive(Clone, Debug)]
pub struct Env {
    pub local: PathBuf,      // %LOCALAPPDATA%
    pub roaming: PathBuf,    // %APPDATA%
    pub temp: PathBuf,       // %TEMP%
    pub windir: PathBuf,     // %SystemRoot%
    pub programdata: PathBuf, // %ProgramData%
}

impl Env {
    pub fn from_system() -> Self {
        let var = |name: &str, fallback: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(fallback))
        };
        Env {
            // Пустой fallback даёт относительный путь — движок такие цели отбрасывает.
            local: var("LOCALAPPDATA", ""),
            roaming: var("APPDATA", ""),
            temp: std::env::var_os("TEMP")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir),
            windir: var("SystemRoot", r"C:\Windows"),
            programdata: var("ProgramData", r"C:\ProgramData"),
        }
    }
}

/// Подпапки с кешем внутри профиля браузера на движке Chromium.
const CHROMIUM_CACHE_DIRS: [&str; 5] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "Service Worker/CacheStorage",
    "Service Worker/ScriptCache",
];
/// Кеши на уровне «User Data» (общие для всех профилей).
const CHROMIUM_SHARED_DIRS: [&str; 3] = ["ShaderCache", "GrShaderCache", "GraphiteDawnCache"];

fn profile_dirs(user_data: &PathBuf) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(user_data) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_profile = name == "Default" || name == "Guest Profile" || name.starts_with("Profile ");
            if is_profile && e.path().is_dir() {
                out.push(e.path());
            }
        }
    }
    out.sort();
    out
}

/// Chrome, Edge, Brave, Vivaldi, Яндекс.Браузер: профили лежат в «User Data».
fn chromium(user_data: PathBuf) -> Vec<Target> {
    let mut targets = Vec::new();
    for profile in profile_dirs(&user_data) {
        for sub in CHROMIUM_CACHE_DIRS {
            targets.push(Target::dir(profile.join(sub)));
        }
    }
    for sub in CHROMIUM_SHARED_DIRS {
        targets.push(Target::dir(user_data.join(sub)));
    }
    targets
}

/// Opera: единственный профиль, кеш прямо в папке продукта.
fn opera(product_dir: PathBuf) -> Vec<Target> {
    CHROMIUM_CACHE_DIRS
        .iter()
        .map(|sub| Target::dir(product_dir.join(sub)))
        .collect()
}

fn firefox(env: &Env) -> Vec<Target> {
    let profiles = env.local.join("Mozilla/Firefox/Profiles");
    let mut targets = Vec::new();
    if let Ok(rd) = fs::read_dir(&profiles) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                targets.push(Target::dir(e.path().join("cache2")));
                targets.push(Target::dir(e.path().join("startupCache")));
            }
        }
    }
    targets
}

fn files(targets: Vec<Target>) -> Kind {
    Kind::Files(targets)
}

/// Полный список категорий для этого компьютера.
pub fn all(env: &Env) -> Vec<Category> {
    let l = &env.local;
    let r = &env.roaming;
    let w = &env.windir;

    vec![
        // ───────── Windows ─────────
        Category {
            id: "user_temp",
            name: "Временные файлы пользователя",
            hint: "Папка %TEMP%. Файлы младше 24 часов не трогаем — их могут использовать запущенные программы.",
            group: Group::System,
            needs_admin: false,
            default_on: true,
            kind: files(vec![Target::dir(&env.temp).min_age_hours(24)]),
        },
        Category {
            id: "win_temp",
            name: "Временные файлы Windows",
            hint: "Папка Windows\\Temp. Файлы младше 24 часов не трогаем.",
            group: Group::System,
            needs_admin: true,
            default_on: true,
            kind: files(vec![Target::dir(w.join("Temp")).min_age_hours(24)]),
        },
        Category {
            id: "recycle_bin",
            name: "Корзина",
            hint: "Удаляет всё содержимое корзины на всех дисках. Восстановить файлы потом будет нельзя.",
            group: Group::System,
            needs_admin: false,
            default_on: true,
            kind: Kind::RecycleBin,
        },
        Category {
            id: "thumbnails",
            name: "Кеш миниатюр и значков",
            hint: "thumbcache и iconcache Проводника. Пересоздаётся сам; часть файлов занята Проводником и будет пропущена.",
            group: Group::System,
            needs_admin: false,
            default_on: true,
            kind: files(vec![Target::dir(l.join("Microsoft/Windows/Explorer"))
                .globs(&["thumbcache_*.db", "iconcache_*.db"])
                .flat()]),
        },
        Category {
            id: "win_update",
            name: "Кеш Центра обновления Windows",
            hint: "Скачанные, но уже установленные обновления (SoftwareDistribution\\Download).",
            group: Group::System,
            needs_admin: true,
            default_on: true,
            kind: files(vec![Target::dir(w.join("SoftwareDistribution/Download"))]),
        },
        Category {
            id: "delivery_opt",
            name: "Кеш оптимизации доставки",
            hint: "Данные, которыми Windows делится с другими ПК для обновлений.",
            group: Group::System,
            needs_admin: true,
            default_on: true,
            kind: files(vec![Target::dir(
                w.join("ServiceProfiles/NetworkService/AppData/Local/Microsoft/Windows/DeliveryOptimization/Cache"),
            )]),
        },
        Category {
            id: "wer",
            name: "Отчёты об ошибках Windows",
            hint: "Очереди и архивы отчётов о сбоях программ.",
            group: Group::System,
            needs_admin: false,
            default_on: true,
            kind: files(vec![
                Target::dir(l.join("Microsoft/Windows/WER")),
                Target::dir(env.programdata.join("Microsoft/Windows/WER/ReportQueue")),
                Target::dir(env.programdata.join("Microsoft/Windows/WER/ReportArchive")),
                Target::dir(env.programdata.join("Microsoft/Windows/WER/Temp")),
            ]),
        },
        Category {
            id: "dumps",
            name: "Дампы памяти и сбоев",
            hint: "MEMORY.DMP, Minidump и CrashDumps. Нужны только для разбора синих экранов.",
            group: Group::System,
            needs_admin: true,
            default_on: true,
            kind: files(vec![
                Target::dir(w.join("MEMORY.DMP")),
                Target::dir(w.join("Minidump")),
                Target::dir(l.join("CrashDumps")),
            ]),
        },
        Category {
            id: "shader_cache",
            name: "Кеш шейдеров (DirectX, NVIDIA, AMD)",
            hint: "Безопасно, но игры при следующем запуске могут дольше подгружаться, пока кеш пересоберётся.",
            group: Group::System,
            needs_admin: false,
            default_on: false,
            kind: files(vec![
                Target::dir(l.join("D3DSCache")),
                Target::dir(l.join("NVIDIA/DXCache")),
                Target::dir(l.join("NVIDIA/GLCache")),
                Target::dir(l.join("AMD/DxCache")),
                Target::dir(l.join("AMD/GLCache")),
            ]),
        },
        Category {
            id: "prefetch",
            name: "Prefetch",
            hint: "Данные для ускорения запуска программ. После очистки первые запуски станут чуть медленнее.",
            group: Group::System,
            needs_admin: true,
            default_on: false,
            kind: files(vec![Target::dir(w.join("Prefetch"))]),
        },
        // ───────── Браузеры ─────────
        browser("chrome", "Google Chrome", chromium(l.join("Google/Chrome/User Data"))),
        browser("edge", "Microsoft Edge", chromium(l.join("Microsoft/Edge/User Data"))),
        browser("yandex", "Яндекс Браузер", chromium(l.join("Yandex/YandexBrowser/User Data"))),
        browser("brave", "Brave", chromium(l.join("BraveSoftware/Brave-Browser/User Data"))),
        browser("vivaldi", "Vivaldi", chromium(l.join("Vivaldi/User Data"))),
        browser("opera", "Opera", opera(l.join("Opera Software/Opera Stable"))),
        browser("operagx", "Opera GX", opera(l.join("Opera Software/Opera GX Stable"))),
        browser("firefox", "Mozilla Firefox", firefox(env)),
        // ───────── Приложения ─────────
        app(
            "discord",
            "Discord",
            "Кеш изображений и скриптов. Пароли и переписка не затрагиваются.",
            vec!["Cache", "Code Cache", "GPUCache"]
                .into_iter()
                .map(|s| Target::dir(r.join("discord").join(s)))
                .collect(),
        ),
        app(
            "vscode",
            "Visual Studio Code",
            "Кеш редактора. Настройки и расширения не затрагиваются.",
            vec!["Cache", "CachedData", "Code Cache", "GPUCache"]
                .into_iter()
                .map(|s| Target::dir(r.join("Code").join(s)))
                .collect(),
        ),
        app(
            "spotify",
            "Spotify",
            "Кеш прослушанных треков. Скачанные для офлайна плейлисты тоже могут быть удалены.",
            vec![Target::dir(l.join("Spotify/Storage")), Target::dir(l.join("Spotify/Data"))],
        ),
        app(
            "steam",
            "Steam (веб-кеш)",
            "Кеш встроенного браузера Steam. Игры и сохранения не затрагиваются.",
            vec![Target::dir(l.join("Steam/htmlcache"))],
        ),
        // ───────── Приватность ─────────
        Category {
            id: "recent",
            name: "Список недавних документов",
            hint: "Ярлыки «Недавние файлы» в Проводнике. Сами файлы остаются на месте.",
            group: Group::Privacy,
            needs_admin: false,
            default_on: false,
            kind: files(vec![Target::dir(r.join("Microsoft/Windows/Recent")).globs(&["*.lnk"]).flat()]),
        },
    ]
}

fn browser(id: &'static str, name: &'static str, targets: Vec<Target>) -> Category {
    Category {
        id,
        name,
        hint: "Только кеш страниц. Пароли, закладки, история и вход в аккаунты не затрагиваются. Закройте браузер перед очисткой.",
        group: Group::Browsers,
        needs_admin: false,
        default_on: true,
        kind: Kind::Files(targets),
    }
}

fn app(id: &'static str, name: &'static str, hint: &'static str, targets: Vec<Target>) -> Category {
    Category {
        id,
        name,
        hint,
        group: Group::Apps,
        needs_admin: false,
        default_on: true,
        kind: Kind::Files(targets),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::{clean_category, scan_category};
    use std::collections::HashSet;
    use std::fs;
    use std::io::Write;
    use tempfile::tempdir;

    fn touch(path: &std::path::Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::File::create(path).unwrap().write_all(&vec![0u8; bytes]).unwrap();
    }

    fn fake_env(base: &std::path::Path) -> Env {
        Env {
            local: base.join("Local"),
            roaming: base.join("Roaming"),
            temp: base.join("Local/Temp"),
            windir: base.join("Windows"),
            programdata: base.join("ProgramData"),
        }
    }

    #[test]
    fn ids_are_unique() {
        let dir = tempdir().unwrap();
        let cats = all(&fake_env(dir.path()));
        let ids: HashSet<_> = cats.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), cats.len());
    }

    #[test]
    fn only_installed_things_are_present() {
        let dir = tempdir().unwrap();
        let env = fake_env(dir.path());
        touch(&env.local.join("Google/Chrome/User Data/Default/Cache/data_0"), 10);
        let cats = all(&env);
        // Корзина есть на любой Windows независимо от папок, поэтому её не считаем.
        let present: Vec<_> = cats
            .iter()
            .filter(|c| c.id != "recycle_bin" && c.present())
            .map(|c| c.id)
            .collect();
        assert_eq!(present, vec!["chrome"]);
    }

    #[test]
    fn chrome_cache_cleaned_but_user_data_survives() {
        let dir = tempdir().unwrap();
        let env = fake_env(dir.path());
        let ud = env.local.join("Google/Chrome/User Data");
        touch(&ud.join("Default/Cache/Cache_Data/f_000001"), 1000);
        touch(&ud.join("Default/Code Cache/js/abc"), 500);
        touch(&ud.join("Profile 2/GPUCache/data_1"), 250);
        touch(&ud.join("ShaderCache/x"), 25);
        // То, что трогать нельзя:
        touch(&ud.join("Default/Login Data"), 77);
        touch(&ud.join("Default/Bookmarks"), 33);
        touch(&ud.join("Default/History"), 44);
        touch(&ud.join("Local State"), 11);

        let cats = all(&env);
        let chrome = cats.iter().find(|c| c.id == "chrome").unwrap();
        let s = scan_category(chrome);
        assert_eq!((s.files, s.bytes), (4, 1775));

        let c = clean_category(chrome);
        assert_eq!((c.files, c.bytes, c.failed), (4, 1775, 0));
        for keep in ["Default/Login Data", "Default/Bookmarks", "Default/History", "Local State"] {
            assert!(ud.join(keep).exists(), "{keep} должен остаться");
        }
        assert!(!ud.join("Default/Cache/Cache_Data/f_000001").exists());
    }

    #[test]
    fn firefox_and_thumbnails_and_dumps() {
        let dir = tempdir().unwrap();
        let env = fake_env(dir.path());
        touch(&env.local.join("Mozilla/Firefox/Profiles/abc.default/cache2/entries/e1"), 100);
        touch(&env.local.join("Mozilla/Firefox/Profiles/abc.default/places.sqlite"), 999);
        touch(&env.local.join("Microsoft/Windows/Explorer/thumbcache_256.db"), 40);
        touch(&env.local.join("Microsoft/Windows/Explorer/ExplorerStartupLog.etl"), 5);
        touch(&env.windir.join("MEMORY.DMP"), 4096);
        touch(&env.windir.join("Minidump/120126-1.dmp"), 300);

        let cats = all(&env);
        let get = |id: &str| cats.iter().find(|c| c.id == id).unwrap();

        assert_eq!(clean_category(get("firefox")).bytes, 100);
        assert!(env.local.join("Mozilla/Firefox/Profiles/abc.default/places.sqlite").exists());

        assert_eq!(clean_category(get("thumbnails")).bytes, 40);
        assert!(env.local.join("Microsoft/Windows/Explorer/ExplorerStartupLog.etl").exists());

        assert_eq!(clean_category(get("dumps")).bytes, 4396);
        assert!(!env.windir.join("MEMORY.DMP").exists());
    }

    #[test]
    fn recent_only_removes_shortcuts() {
        let dir = tempdir().unwrap();
        let env = fake_env(dir.path());
        let recent = env.roaming.join("Microsoft/Windows/Recent");
        touch(&recent.join("report.docx.lnk"), 10);
        touch(&recent.join("AutomaticDestinations/keep.dat"), 20);
        let cats = all(&env);
        let c = clean_category(cats.iter().find(|c| c.id == "recent").unwrap());
        assert_eq!(c.files, 1);
        assert!(recent.join("AutomaticDestinations/keep.dat").exists());
    }

    #[test]
    fn missing_env_vars_produce_no_dangerous_targets() {
        // Пустые LOCALAPPDATA/APPDATA → относительные пути → движок их игнорирует.
        let env = Env {
            local: PathBuf::new(),
            roaming: PathBuf::new(),
            temp: PathBuf::new(),
            windir: PathBuf::new(),
            programdata: PathBuf::new(),
        };
        for cat in all(&env) {
            // Корзина не зависит от путей и на Windows читает реальное состояние системы.
            if matches!(cat.kind, Kind::RecycleBin) {
                continue;
            }
            if let Kind::Files(ts) = &cat.kind {
                for t in ts {
                    assert!(!t.root.is_absolute(), "{}: {:?}", cat.id, t.root);
                }
            }
            assert_eq!(scan_category(&cat).files, 0, "{}", cat.id);
        }
    }
}
