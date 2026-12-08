//! Ce qui est déjà installé sur la machine sans être passé par Debload.
//!
//! Debload ne reconnaît d'emblée que ce qu'il a posé lui-même : un paquet npm
//! qu'il a installé, un paquet Debian dont il a appris le nom, une AppImage
//! qu'il a notée. Un logiciel venu d'ailleurs (un dépôt apt, un snap, un
//! installeur officiel) restait donc proposé à l'installation, comme s'il
//! manquait. L'installer une seconde fois en faisait deux copies qui se
//! disputent la même commande.
//!
//! Ce module répond à une seule question : « y a-t-il déjà quelque chose ici
//! sous ce nom ? ». Il ne prétend pas que c'est le même logiciel : il le dit,
//! et l'utilisateur garde la main.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::npm::tilde;
use crate::pkg::{query_installed, validate_package_name};
use crate::runner::CommandRunner;
use crate::settings::Platform;

/// Une présence trouvée hors de Debload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Elsewhere {
    /// D'où elle vient, en un mot que l'on reconnaît : « apt », « snap »,
    /// « flatpak », « cargo »… `None` quand rien ne permet de le dire.
    pub source: Option<String>,
    /// La version, quand le gestionnaire qui l'a posée la donne.
    pub version: Option<String>,
    /// Ce qui a été trouvé : la commande, ou le dossier de l'application.
    /// Le dossier personnel est écrit `~`.
    pub location: Option<String>,
}

/// De quoi chercher : la plateforme, le PATH, et les dossiers à ignorer.
pub struct Probe<'a> {
    pub runner: &'a dyn CommandRunner,
    pub platform: Platform,
    pub home: &'a Path,
    pub path_var: Option<&'a OsStr>,
    /// Le dossier « Applications » de macOS.
    pub applications_dir: &'a Path,
    /// Des dossiers du PATH où une trouvaille ne compte pas : ceux que
    /// l'appelant surveille déjà lui-même, comme le dossier des commandes npm
    /// pour l'onglet npm.
    pub skip: Vec<PathBuf>,
    /// Les paquets Debian installés parmi les noms cherchés, lus d'un seul
    /// appel par `preload`. Sans lui, chaque nom coûte un appel à dpkg.
    pub debian: Option<HashMap<String, Option<String>>>,
}

/// Un nom qu'on peut chercher sans risque : pas de chemin, pas d'option.
fn plain_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// Les noms sous lesquels chercher un logiciel connu par ces libellés.
///
/// « Visual Studio Code » se cherche en `visual-studio-code`, « MailFlow » en
/// `mailflow` : en minuscules, les blancs remplacés par des tirets, sans
/// doublon, et rien qui ne soit un nom simple.
pub fn candidates<S: AsRef<str>>(labels: &[S]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for label in labels {
        let name = label
            .as_ref()
            .trim()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-");
        if plain_name(&name) && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

impl Probe<'_> {
    /// Cherche, dans l'ordre : un paquet Debian à ce nom, une commande à ce
    /// nom dans le PATH, puis, sous macOS, une application à ce nom.
    pub fn find(&self, names: &[String]) -> Option<Elsewhere> {
        if self.platform == Platform::Debian {
            for name in names {
                if let Some(found) = self.debian_package(name) {
                    return Some(found);
                }
            }
        }

        for name in names {
            if let Some(path) = self.command(name) {
                return Some(self.describe_command(&path));
            }
        }

        if self.platform == Platform::MacOs {
            return self.mac_application(names);
        }
        None
    }

    /// Demande à dpkg, d'un seul appel, lesquels de ces noms sont des paquets
    /// installés. Une page entière ne coûte ainsi qu'un appel.
    pub fn preload(&mut self, names: &[String]) {
        if self.platform != Platform::Debian {
            return;
        }
        let wanted: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|n| validate_package_name(n).is_ok())
            .collect();
        let mut found = HashMap::new();
        if !wanted.is_empty() {
            let mut args = vec!["-W", "-f=${Package}|${db:Status-Status}|${Version}\\n"];
            args.extend(&wanted);
            // dpkg sort en erreur dès qu'un nom lui est inconnu, mais liste
            // quand même les autres : c'est la sortie qui compte.
            if let Ok(out) = self.runner.run("dpkg-query", &args) {
                for line in out.stdout.lines() {
                    let mut parts = line.split('|');
                    if let (Some(name), Some("installed"), version) =
                        (parts.next(), parts.next(), parts.next())
                    {
                        let version = version.filter(|v| !v.is_empty()).map(str::to_string);
                        found.insert(name.to_string(), version);
                    }
                }
            }
        }
        self.debian = Some(found);
    }

    fn debian_package(&self, name: &str) -> Option<Elsewhere> {
        let version = match &self.debian {
            Some(known) => known.get(name)?.clone(),
            None => {
                let state = query_installed(self.runner, name).ok()?;
                if !state.installed {
                    return None;
                }
                state.version
            }
        };
        Some(Elsewhere {
            source: Some("apt".to_string()),
            version,
            location: self.command(name).map(|p| tilde(&p, self.home)),
        })
    }

    /// La première commande de ce nom que trouverait le shell.
    fn command(&self, name: &str) -> Option<PathBuf> {
        if !plain_name(name) {
            return None;
        }
        let var = self.path_var?;
        let names: Vec<String> = if cfg!(windows) {
            ["exe", "cmd", "bat"]
                .iter()
                .map(|ext| format!("{name}.{ext}"))
                .collect()
        } else {
            vec![name.to_string()]
        };

        std::env::split_paths(var)
            .filter(|dir| !dir.as_os_str().is_empty() && !self.skip.contains(dir))
            .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
            .find(|candidate| executable(candidate))
    }

    /// D'où vient une commande, lu dans son chemin, ou demandé à dpkg.
    fn describe_command(&self, path: &Path) -> Elsewhere {
        let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let location = Some(tilde(path, self.home));

        if let Some(source) = source_from_path(&real, self.home) {
            return Elsewhere {
                source: Some(source.to_string()),
                version: None,
                location,
            };
        }

        if self.platform == Platform::Debian {
            for candidate in [path, real.as_path()] {
                if let Some(package) = self.dpkg_owner(candidate) {
                    let version = query_installed(self.runner, &package)
                        .ok()
                        .and_then(|s| s.version);
                    return Elsewhere {
                        source: Some("apt".to_string()),
                        version,
                        location,
                    };
                }
            }
        }

        Elsewhere {
            source: None,
            version: None,
            location,
        }
    }

    /// Le paquet Debian qui a posé ce fichier, s'il y en a un.
    fn dpkg_owner(&self, path: &Path) -> Option<String> {
        let path = path.to_str()?;
        let out = self.runner.run("dpkg-query", &["-S", path]).ok()?;
        if !out.success() {
            return None;
        }
        // « paquet: /chemin », ou « paquet:amd64: /chemin ».
        let line = out.stdout.lines().next()?;
        let (owners, _) = line.split_once(": ")?;
        let first = owners.split(", ").next()?;
        let package = first.split(':').next()?.trim();
        plain_name(package).then(|| package.to_string())
    }

    fn mac_application(&self, names: &[String]) -> Option<Elsewhere> {
        let wanted: Vec<String> = names.iter().map(|n| n.replace('-', "")).collect();
        let entries = std::fs::read_dir(self.applications_dir).ok()?;
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(stem) = file_name.to_str().and_then(|n| n.strip_suffix(".app")) else {
                continue;
            };
            let key = stem.to_lowercase().replace([' ', '-'], "");
            if wanted.contains(&key) {
                return Some(Elsewhere {
                    source: None,
                    version: None,
                    location: Some(tilde(&entry.path(), self.home)),
                });
            }
        }
        None
    }
}

/// Le gestionnaire que trahit un chemin, quand il en trahit un.
fn source_from_path(path: &Path, home: &Path) -> Option<&'static str> {
    let text = path.to_string_lossy();
    let in_home = |rest: &str| path.starts_with(home.join(rest));

    if text.starts_with("/snap/") {
        Some("snap")
    } else if text.contains("/flatpak/") {
        Some("flatpak")
    } else if in_home(".cargo/bin") {
        Some("cargo")
    } else if text.contains("/node_modules/") {
        Some("npm")
    } else if in_home(".local/share/pnpm") {
        Some("pnpm")
    } else if text.starts_with("/home/linuxbrew/") || text.starts_with("/opt/homebrew/") {
        Some("brew")
    } else if in_home(".local/share/uv/tools") || in_home(".local/pipx") {
        Some("python")
    } else {
        None
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{CommandOutput, FakeRunner};

    #[cfg(unix)]
    fn place(dir: &Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn probe<'a>(
        runner: &'a FakeRunner,
        platform: Platform,
        home: &'a Path,
        path_var: Option<&'a OsStr>,
    ) -> Probe<'a> {
        Probe {
            runner,
            platform,
            home,
            path_var,
            applications_dir: home,
            skip: Vec::new(),
            debian: None,
        }
    }

    #[test]
    fn labels_become_names_one_can_look_for() {
        assert_eq!(
            candidates(&["Visual Studio Code", "vscode", "VSCode", "../etc", "--help"]),
            vec!["visual-studio-code", "vscode"]
        );
    }

    #[test]
    fn a_debian_package_of_that_name_is_found_with_its_version() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeRunner::new();
        fake.on(
            &["dpkg-query", "claude-code"],
            CommandOutput::ok("installed|2.1.332-1|amd64"),
        );

        let found = probe(&fake, Platform::Debian, home.path(), None)
            .find(&["claude-code".to_string()])
            .unwrap();

        assert_eq!(found.source.as_deref(), Some("apt"));
        assert_eq!(found.version.as_deref(), Some("2.1.332-1"));
    }

    #[cfg(unix)]
    #[test]
    fn a_command_on_the_path_is_traced_back_to_its_package() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("usr-bin");
        let claude = place(&bin, "claude");
        let var = std::env::join_paths([&bin]).unwrap();

        let fake = FakeRunner::new();
        fake.on(&["-W", "claude-code"], CommandOutput::fail(1, ""));
        fake.on(&["-W", "claude"], CommandOutput::fail(1, ""));
        fake.on(
            &["-S", "claude"],
            CommandOutput::ok(&format!("claude-code: {}\n", claude.display())),
        );

        let found = probe(&fake, Platform::Debian, Path::new("/ailleurs"), Some(&var))
            .find(&["claude-code".to_string(), "claude".to_string()])
            .unwrap();

        assert_eq!(found.source.as_deref(), Some("apt"));
        assert_eq!(found.location, Some(claude.display().to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn the_path_tells_where_a_command_comes_from() {
        let home = tempfile::tempdir().unwrap();
        place(&home.path().join(".cargo/bin"), "bat");
        let var = std::env::join_paths([home.path().join(".cargo/bin")]).unwrap();
        let fake = FakeRunner::new();

        let found = probe(&fake, Platform::LinuxOther, home.path(), Some(&var))
            .find(&["bat".to_string()])
            .unwrap();

        assert_eq!(found.source.as_deref(), Some("cargo"));
        assert_eq!(found.location.as_deref(), Some("~/.cargo/bin/bat"));
        // Hors Debian, dpkg n'est jamais interrogé.
        assert!(fake.calls().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_skipped_directory_does_not_count() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("npm-bin");
        place(&bin, "tsc");
        let var = std::env::join_paths([&bin]).unwrap();
        let fake = FakeRunner::new();

        let mut p = probe(&fake, Platform::LinuxOther, home.path(), Some(&var));
        p.skip = vec![bin];

        assert_eq!(p.find(&["tsc".to_string()]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_not_executable_is_not_a_command() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("notes"), b"").unwrap();
        let var = std::env::join_paths([home.path()]).unwrap();
        let fake = FakeRunner::new();

        assert_eq!(
            probe(&fake, Platform::LinuxOther, home.path(), Some(&var))
                .find(&["notes".to_string()]),
            None
        );
    }

    #[test]
    fn a_mac_application_is_found_under_its_displayed_name() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("Mail Flow.app")).unwrap();
        let fake = FakeRunner::new();

        let found = probe(&fake, Platform::MacOs, home.path(), None)
            .find(&candidates(&["MailFlow"]))
            .unwrap();

        assert_eq!(found.location.as_deref(), Some("~/Mail Flow.app"));
    }

    #[test]
    fn a_whole_page_costs_dpkg_a_single_call() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeRunner::new();
        fake.on(
            &["dpkg-query", "-W"],
            CommandOutput {
                status: Some(1),
                stdout: "claude-code|installed|2.1.332-1\nvieux|config-files|\n".to_string(),
                stderr: "dpkg-query: aucun paquet ne correspond à absent\n".to_string(),
            },
        );

        let mut p = probe(&fake, Platform::Debian, home.path(), None);
        let names = candidates(&["claude-code", "vieux", "absent"]);
        p.preload(&names);

        assert_eq!(
            p.find(&["claude-code".to_string()])
                .unwrap()
                .version
                .as_deref(),
            Some("2.1.332-1")
        );
        // Un paquet retiré dont il ne reste que la configuration n'est pas là.
        assert_eq!(p.find(&["vieux".to_string()]), None);
        assert_eq!(p.find(&["absent".to_string()]), None);
        assert_eq!(fake.calls().len(), 1);
    }

    #[test]
    fn nothing_found_is_nothing_said() {
        let home = tempfile::tempdir().unwrap();
        let fake = FakeRunner::new();
        fake.on(&["dpkg-query"], CommandOutput::fail(1, ""));

        assert_eq!(
            probe(&fake, Platform::Debian, home.path(), None).find(&["absent".to_string()]),
            None
        );
    }
}
