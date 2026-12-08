//! Accès aux releases GitHub.
//!
//! Debload ne parle qu'à `api.github.com` et ne télécharge que depuis les
//! hôtes de GitHub : une release ne peut pas le rediriger ailleurs.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::DebloadError;
use crate::runner::CommandRunner;
use crate::settings::Platform;

/// Hôtes depuis lesquels un fichier peut être téléchargé.
const GITHUB_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Les autres sources officielles, chacune bornée à un préfixe de chemin :
/// `proton.me` n'est autorisé que sous `/download/`, où Proton sert ses
/// paquets et ses flux de versions.
const OFFICIAL_SOURCES: [(&str, &str); 1] = [("proton.me", "/download/")];

/// Un dépôt, réduit à ce qui l'identifie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub struct RepoRef {
    pub owner: String,
    pub repo: String,
}

impl RepoRef {
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub name: String,
    /// URL de téléchargement, validée avant usage.
    pub url: String,
    pub size: u64,
    /// L'empreinte SHA-512 publiée par la source, en hexadécimal. GitHub n'en
    /// donne pas dans son API ; un flux officiel comme celui de Proton, si.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha512: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub tag: String,
    /// Tag débarrassé de son « v » initial, pour comparaison avec dpkg.
    pub version: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

/// Accepte les formes qu'on a sous la main : URL complète, `owner/repo`,
/// avec ou sans `.git`, avec ou sans barre finale.
pub fn parse_repo_ref(input: &str) -> Result<RepoRef, DebloadError> {
    let invalid = || DebloadError::InvalidRepo(input.to_string());

    let trimmed = input.trim();
    let without_scheme = trimmed
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("git@");

    let path = without_scheme
        .strip_prefix("github.com/")
        .or_else(|| without_scheme.strip_prefix("github.com:"))
        .or_else(|| without_scheme.strip_prefix("www.github.com/"))
        .unwrap_or(without_scheme);

    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.split('/');

    let owner = parts.next().filter(|s| !s.is_empty()).ok_or_else(invalid)?;
    let repo = parts.next().filter(|s| !s.is_empty()).ok_or_else(invalid)?;

    // Un segment supplémentaire signifie qu'on visait autre chose que la
    // racine du dépôt (une release, un fichier…) : on l'ignore volontairement.
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
            && !s.starts_with('.')
    };

    if !valid(owner) || !valid(repo) {
        return Err(invalid());
    }

    Ok(RepoRef {
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

/// Retire le « v » que portent la plupart des tags de version.
pub fn tag_to_version(tag: &str) -> String {
    tag.strip_prefix('v')
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(tag)
        .to_string()
}

/// L'hôte et le chemin d'une URL `https://`, ou rien.
///
/// Ce qui précède un `@` est un identifiant, pas l'hôte : `github.com@evil.com`
/// mène chez `evil.com`. La requête et le fragment ne font pas partie du chemin.
fn host_and_path(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.split('@').next_back().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");

    let after = &rest[end..];
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    Some((host, &after[..path_end]))
}

/// Refuse toute URL qui sortirait de GitHub ou des sources officielles.
pub fn is_allowed_download_url(url: &str) -> bool {
    let Some((host, path)) = host_and_path(url) else {
        return false;
    };

    if GITHUB_HOSTS.contains(&host) {
        return true;
    }

    // Un `..` remonterait hors du préfixe autorisé, écrit en clair ou encodé.
    let lowered = path.to_ascii_lowercase();
    if lowered.contains("..") || lowered.contains("%2e") {
        return false;
    }
    OFFICIAL_SOURCES
        .iter()
        .any(|(allowed, prefix)| host == *allowed && path.starts_with(prefix))
}

/// Vrai pour une adresse de GitHub : la seule à qui confier le jeton `gh`.
pub fn is_github_url(url: &str) -> bool {
    host_and_path(url).is_some_and(|(host, _)| GITHUB_HOSTS.contains(&host))
}

/// Ne garde que les fichiers qui ont un sens sur le système visé.
///
/// Le filtre par architecture n'est appliqué que s'il laisse un candidat :
/// beaucoup de projets ne mentionnent pas l'architecture dans le nom du
/// fichier, et les écarter reviendrait à ne rien proposer.
pub fn select_assets(assets: &[Asset], arch: &str, platform: Platform) -> Vec<Asset> {
    let extensions = platform.extensions();

    let candidates: Vec<Asset> = assets
        .iter()
        .filter(|a| {
            let name = a.name.to_lowercase();
            extensions.iter().any(|ext| name.ends_with(ext))
        })
        .cloned()
        .collect();

    if candidates.len() <= 1 {
        return candidates;
    }

    // Les projets orthographient l'architecture comme ils veulent : LocalSend
    // publie « linux-x86-64.deb » là où d'autres écrivent « amd64 ».
    let aliases: &[&str] = match arch {
        "amd64" => &["amd64", "x86_64", "x86-64", "x64"],
        "arm64" => &["arm64", "aarch64", "arm-64"],
        "armhf" => &["armhf", "armv7", "arm-32"],
        "i386" => &["i386", "i686", "x86-32"],
        other => return keep_matching(&candidates, &[other]).unwrap_or(candidates),
    };

    keep_matching(&candidates, aliases).unwrap_or(candidates)
}

/// Cas Debian, conservé pour ce qui ne raisonne qu'en paquets.
pub fn select_deb_assets(assets: &[Asset], arch: &str) -> Vec<Asset> {
    select_assets(assets, arch, Platform::Debian)
}

fn keep_matching(candidates: &[Asset], aliases: &[&str]) -> Option<Vec<Asset>> {
    let matched: Vec<Asset> = candidates
        .iter()
        .filter(|a| {
            let name = a.name.to_lowercase();
            aliases.iter().any(|alias| name.contains(alias))
        })
        .cloned()
        .collect();

    (!matched.is_empty()).then_some(matched)
}

/// Architecture Debian de la machine.
pub fn host_architecture(runner: &dyn CommandRunner) -> String {
    runner
        .run("dpkg", &["--print-architecture"])
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "amd64".to_string())
}

/// Même chose, mais une seule fois par exécution.
///
/// L'architecture ne change pas en cours de route, et le catalogue interroge
/// vingt dépôts d'affilée : sans ce cache, chacun relancerait `dpkg`.
pub fn cached_host_architecture(runner: &dyn CommandRunner) -> String {
    static ARCH: OnceLock<String> = OnceLock::new();
    ARCH.get_or_init(|| host_architecture(runner)).clone()
}

// --- Réseau ----------------------------------------------------------------

/// Décode la réponse de l'API GitHub pour une release.
pub fn parse_release(body: &str) -> Result<Release, DebloadError> {
    #[derive(Deserialize)]
    struct RawAsset {
        name: String,
        browser_download_url: String,
        #[serde(default)]
        size: u64,
    }
    #[derive(Deserialize)]
    struct RawRelease {
        tag_name: String,
        #[serde(default)]
        published_at: Option<String>,
        #[serde(default)]
        prerelease: bool,
        #[serde(default)]
        assets: Vec<RawAsset>,
    }

    let raw: RawRelease = serde_json::from_str(body)
        .map_err(|e| DebloadError::GithubFailed(format!("réponse illisible : {e}")))?;

    Ok(Release {
        version: tag_to_version(&raw.tag_name),
        tag: raw.tag_name,
        published_at: raw.published_at,
        prerelease: raw.prerelease,
        assets: raw
            .assets
            .into_iter()
            .map(|a| Asset {
                name: a.name,
                url: a.browser_download_url,
                size: a.size,
                sha512: None,
            })
            .collect(),
    })
}

/// Jeton de la session `gh`, s'il y en a une.
///
/// Il débloque les dépôts privés et relève la limite d'appels. Il n'est jamais
/// écrit sur disque ni transmis à l'interface.
pub fn gh_token(runner: &dyn CommandRunner) -> Option<String> {
    let out = runner.run("gh", &["auth", "token"]).ok()?;
    if !out.success() {
        return None;
    }
    let token = out.stdout.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// Même chose, mais une seule fois par exécution.
///
/// `gh auth token` lance un processus ; le refaire pour chacun des vingt
/// dépôts du catalogue revenait à ouvrir vingt processus en même temps que
/// vingt requêtes réseau, au pire moment.
pub fn cached_gh_token(runner: &dyn CommandRunner) -> Option<String> {
    static TOKEN: OnceLock<Option<String>> = OnceLock::new();
    TOKEN.get_or_init(|| gh_token(runner)).clone()
}

/// L'agent HTTP des appels à l'API, partagé par toute l'application.
///
/// Un agent par requête rouvrait une connexion et relançait une résolution de
/// nom à chaque fois. Celui-ci garde son pool : les vingt dépôts du catalogue
/// se partagent la même connexion à `api.github.com`.
///
/// Le plafond de trente secondes vaut pour l'échange complet : une réponse
/// d'API tient dans quelques kilo-octets, elle n'a aucune raison de traîner.
/// Le registre npm s'en sert aussi, pour les mêmes raisons.
pub(crate) fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent("Debload")
            .build()
            .into()
    })
}

/// L'agent réservé aux téléchargements de fichiers.
///
/// Il lui faut sa propre configuration : un plafond global tuerait le transfert
/// en cours de route. Un paquet de 250 Mo sur une ligne à 80 ko/s met près
/// d'une heure à arriver, et l'utilisateur voyait l'opération s'interrompre à
/// 1 % sans explication. Seules la connexion et l'attente des en-têtes sont
/// bornées ici : passé ce point, on laisse les octets arriver aussi longtemps
/// qu'il le faut.
fn download_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| build_download_agent(Duration::from_secs(60)))
}

/// La configuration de l'agent de téléchargement, plafond des en-têtes à part.
///
/// Le plafond se passe en argument pour une seule raison : un test ne peut pas
/// attendre soixante secondes pour vérifier qu'un transfert lent survit. Avec
/// une demi-seconde, il le vérifie tout de suite.
fn build_download_agent(recv_response: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(None)
        .timeout_per_call(None)
        .timeout_recv_body(None)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(recv_response))
        .user_agent("Debload")
        .build()
        .into()
}

/// Vrai pour une panne passagère, qu'il vaut la peine de retenter.
///
/// Un 404 ne s'arrangera pas en réessayant ; un DNS qui bafouille, si.
fn is_transient(err: &ureq::Error) -> bool {
    matches!(
        err,
        ureq::Error::Io(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(_)
            | ureq::Error::StatusCode(500..=599)
    )
}

/// Vrai quand l'échec vient du lien réseau, pas de GitHub.
fn is_offline(err: &ureq::Error) -> bool {
    matches!(
        err,
        ureq::Error::Io(_)
            | ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(_)
    )
}

/// Rejoue un appel tant qu'il échoue pour une raison passagère.
///
/// Au lancement, le résolveur du système reçoit toutes les demandes d'un coup
/// et peut répondre « échec temporaire » alors que le réseau est bien là. Une
/// pause de quelques centaines de millisecondes suffit à le laisser souffler.
fn with_retry<T>(
    attempts: u32,
    mut call: impl FnMut() -> Result<T, ureq::Error>,
) -> Result<T, ureq::Error> {
    let mut delay = Duration::from_millis(300);
    let mut left = attempts.saturating_sub(1);

    loop {
        match call() {
            Err(err) if left > 0 && is_transient(&err) => {
                std::thread::sleep(delay);
                delay *= 3;
                left -= 1;
            }
            outcome => return outcome,
        }
    }
}

/// Traduit un échec de transport en erreur métier.
pub(crate) fn transport_error(err: ureq::Error) -> DebloadError {
    if is_offline(&err) {
        DebloadError::Offline(err.to_string())
    } else {
        DebloadError::GithubFailed(err.to_string())
    }
}

/// Interroge l'API pour la dernière release publiée d'un dépôt.
pub fn fetch_latest_release(repo: &RepoRef, token: Option<&str>) -> Result<Release, DebloadError> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/releases/latest",
        repo.owner, repo.repo
    );

    // La requête se reconstruit à chaque tentative : un constructeur ureq se
    // consomme en partant, il ne se rejoue pas.
    let send = || {
        let mut request = agent()
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");

        if let Some(token) = token {
            request = request.header("Authorization", &format!("Bearer {token}"));
        }

        request.call()
    };

    let mut response = match with_retry(3, send) {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => {
            return Err(DebloadError::NoRelease(repo.slug()));
        }
        Err(ureq::Error::StatusCode(403)) | Err(ureq::Error::StatusCode(429)) => {
            return Err(DebloadError::GithubRateLimited);
        }
        Err(ureq::Error::StatusCode(code)) => {
            return Err(DebloadError::GithubFailed(format!(
                "GitHub a répondu {code}"
            )));
        }
        Err(err) => return Err(transport_error(err)),
    };

    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| DebloadError::GithubFailed(e.to_string()))?;

    parse_release(&body)
}

/// Décode la liste des releases et retient la plus récente.
///
/// GitHub les renvoie de la plus neuve à la plus ancienne ; on écarte
/// seulement les brouillons, qui ne sont visibles que de leurs auteurs.
pub fn parse_newest_release(body: &str) -> Result<Release, DebloadError> {
    #[derive(Deserialize)]
    struct RawDraft {
        #[serde(default)]
        draft: bool,
    }

    let raw: Vec<serde_json::Value> = serde_json::from_str(body)
        .map_err(|e| DebloadError::GithubFailed(format!("réponse illisible : {e}")))?;

    for entry in raw {
        let is_draft = serde_json::from_value::<RawDraft>(entry.clone())
            .map(|d| d.draft)
            .unwrap_or(false);
        if is_draft {
            continue;
        }
        if let Ok(release) = parse_release(&entry.to_string()) {
            return Ok(release);
        }
    }

    Err(DebloadError::NoRelease(
        "aucune release publiée".to_string(),
    ))
}

/// Interroge l'API en acceptant les préversions.
///
/// `releases/latest` les ignore par construction : pour les voir il faut lire
/// la liste complète et prendre la première.
pub fn fetch_newest_release(repo: &RepoRef, token: Option<&str>) -> Result<Release, DebloadError> {
    let url = format!(
        "https://api.github.com/repos/{}/{}/releases?per_page=10",
        repo.owner, repo.repo
    );

    let send = || {
        let mut request = agent()
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");

        if let Some(token) = token {
            request = request.header("Authorization", &format!("Bearer {token}"));
        }

        request.call()
    };

    let mut response = match with_retry(3, send) {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => {
            return Err(DebloadError::NoRelease(repo.slug()));
        }
        Err(ureq::Error::StatusCode(403)) | Err(ureq::Error::StatusCode(429)) => {
            return Err(DebloadError::GithubRateLimited);
        }
        Err(ureq::Error::StatusCode(code)) => {
            return Err(DebloadError::GithubFailed(format!(
                "GitHub a répondu {code}"
            )));
        }
        Err(err) => return Err(transport_error(err)),
    };

    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| DebloadError::GithubFailed(e.to_string()))?;

    parse_newest_release(&body).map_err(|e| match e {
        DebloadError::NoRelease(_) => DebloadError::NoRelease(repo.slug()),
        other => other,
    })
}

/// Télécharge un fichier en rendant compte de l'avancement.
///
/// `on_progress` reçoit le pourcentage, les octets déjà reçus et la taille
/// totale attendue — zéro quand le serveur ne l'annonce pas.
pub fn download(
    asset: &Asset,
    destination: &Path,
    token: Option<&str>,
    on_progress: &dyn Fn(f32, u64, u64),
) -> Result<(), DebloadError> {
    if !is_allowed_download_url(&asset.url) {
        return Err(DebloadError::UntrustedUrl(asset.url.clone()));
    }

    // Le jeton ouvre les dépôts privés de l'utilisateur : il ne part que vers
    // GitHub, quoi que l'appelant ait passé.
    let token = token.filter(|_| is_github_url(&asset.url));

    fetch_to_file(
        download_agent(),
        &asset.url,
        asset.size,
        destination,
        token,
        asset.sha512.as_deref(),
        on_progress,
    )
}

/// Le transfert lui-même, une fois l'adresse jugée digne de confiance.
///
/// Séparé de `download` pour deux raisons : le contrôle d'hôte n'a rien à voir
/// avec l'écriture d'un fichier, et un test a besoin de viser un serveur local
/// — que `is_allowed_download_url` refuserait, à juste titre.
fn fetch_to_file(
    agent: &ureq::Agent,
    url: &str,
    announced_size: u64,
    destination: &Path,
    token: Option<&str>,
    expected_sha512: Option<&str>,
    on_progress: &dyn Fn(f32, u64, u64),
) -> Result<(), DebloadError> {
    // Seule l'ouverture se retente : une fois les octets en train d'arriver,
    // rejouer la requête écraserait ce qui a déjà été écrit.
    let send = || {
        let mut request = agent.get(url).header("Accept", "application/octet-stream");
        if let Some(token) = token {
            request = request.header("Authorization", &format!("Bearer {token}"));
        }
        request.call()
    };

    let mut response = with_retry(3, send).map_err(transport_error)?;

    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(announced_size);

    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|e| DebloadError::Io(e.to_string()))?;
    }

    // Les octets arrivent dans un fichier à part, renommé seulement une fois
    // le compte bon. Un transfert coupé laissait jusqu'ici un paquet tronqué
    // sous le nom du vrai : trois mégaoctets qui ressemblaient à une release,
    // que plus rien ne distinguait d'un fichier complet.
    let partial = partial_path(destination);

    let outcome =
        write_body(&mut response, &partial, total, on_progress).and_then(|(written, digest)| {
            // Un serveur peut fermer proprement en milieu de course : la lecture
            // rend alors zéro sans erreur, et le fichier paraît fini. Seul le
            // compte le dit. Sans taille annoncée, il n'y a rien à comparer.
            if total > 0 && written != total {
                return Err(DebloadError::Truncated {
                    expected: total,
                    received: written,
                });
            }
            // Le compte est bon, reste à savoir si ce sont les bons octets : une
            // source qui publie son empreinte permet de le vérifier.
            if let Some(expected) = expected_sha512 {
                if !expected.trim().eq_ignore_ascii_case(&digest) {
                    let name = destination
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    return Err(DebloadError::ChecksumMismatch(name));
                }
            }
            std::fs::rename(&partial, destination).map_err(|e| DebloadError::Io(e.to_string()))
        });

    // Un seul endroit pour le ménage : quelle que soit la façon dont le
    // transfert a échoué, il ne doit rien rester sur le disque.
    if outcome.is_err() {
        let _ = std::fs::remove_file(&partial);
    }

    outcome
}

/// Écrit le corps de la réponse dans un fichier, et rend le compte des octets
/// avec leur empreinte SHA-512, calculée au fil de l'écriture.
///
/// Le nettoyage en cas d'échec reste à l'appelant : cette fonction ne connaît
/// qu'un chemin où écrire.
fn write_body(
    response: &mut ureq::http::Response<ureq::Body>,
    path: &Path,
    total: u64,
    on_progress: &dyn Fn(f32, u64, u64),
) -> Result<(u64, String), DebloadError> {
    use sha2::{Digest, Sha512};

    let mut hasher = Sha512::new();
    let mut file = std::fs::File::create(path).map_err(|e| DebloadError::Io(e.to_string()))?;
    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut written: u64 = 0;
    let mut last_reported = -1_i32;
    let mut last_emit = Instant::now();

    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|e| DebloadError::Io(e.to_string()))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])
            .map_err(|e| DebloadError::Io(e.to_string()))?;
        hasher.update(&buffer[..read]);
        written += read as u64;

        let percent = if total > 0 {
            (written as f64 / total as f64 * 100.0) as f32
        } else {
            0.0
        };

        // On annonce à chaque point de pourcentage — mais aussi toutes les
        // demi-secondes : sur un paquet de 250 Mo, un point vaut plusieurs
        // minutes d'attente, et une barre figée ressemble à une panne.
        let rounded = percent.round() as i32;
        if rounded != last_reported || last_emit.elapsed() >= Duration::from_millis(500) {
            last_reported = rounded;
            last_emit = Instant::now();
            on_progress(percent.clamp(0.0, 100.0), written, total);
        }
    }

    file.flush().map_err(|e| DebloadError::Io(e.to_string()))?;

    let digest = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((written, digest))
}

/// Le nom du fichier en cours de réception.
///
/// Un suffixe, pas un autre dossier : le renommage doit rester sur le même
/// système de fichiers pour être instantané et atomique.
fn partial_path(destination: &Path) -> std::path::PathBuf {
    let mut name = destination.as_os_str().to_os_string();
    name.push(".part");
    std::path::PathBuf::from(name)
}

/// Ce que dit la barre pendant un téléchargement.
///
/// La taille voyage dans le libellé : sur un paquet de plusieurs centaines de
/// méga-octets, un pourcentage seul ne dit pas si ça avance. Sans taille
/// annoncée par le serveur, on dit ce qui est déjà arrivé.
pub fn download_label(what: &str, done: u64, total: u64) -> String {
    if total > 0 {
        format!(
            "Téléchargement du {what} : {} sur {}",
            human_size(done),
            human_size(total)
        )
    } else {
        format!("Téléchargement du {what} : {} reçus", human_size(done))
    }
}

/// Ce que la fiche d'un dépôt dit de lui, au-delà de ses releases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub description: Option<String>,
    /// Le site du projet, toujours une adresse web : il finit dans le navigateur.
    pub homepage: Option<String>,
}

/// Une adresse de site qu'on peut confier au navigateur, ou rien.
///
/// Le champ est libre sur GitHub : on n'y garde que du `http` ou du `https`,
/// jamais `javascript:` ni `file:`. Un domaine nu, que GitHub laisse écrire,
/// reçoit `https://`.
pub fn web_homepage(raw: &str) -> Option<String> {
    let site = raw.trim();
    if site.is_empty() || site.chars().any(char::is_whitespace) {
        return None;
    }

    let url = if site.starts_with("https://") || site.starts_with("http://") {
        site.to_string()
    } else if !site.contains(':') && !site.starts_with('/') && site.contains('.') {
        format!("https://{site}")
    } else {
        return None;
    };

    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or("");
    (!host.is_empty()).then_some(url)
}

/// Décode la fiche d'un dépôt, pour n'en garder que sa description et son site.
pub fn parse_repo_info(json: &str) -> Result<RepoInfo, DebloadError> {
    #[derive(Deserialize)]
    struct Raw {
        description: Option<String>,
        homepage: Option<String>,
    }

    let raw: Raw =
        serde_json::from_str(json).map_err(|e| DebloadError::GithubFailed(e.to_string()))?;
    Ok(RepoInfo {
        description: raw
            .description
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty()),
        homepage: raw.homepage.as_deref().and_then(web_homepage),
    })
}

/// Lit la fiche d'un dépôt. Une seule tentative : c'est un complément, qui ne
/// doit pas faire attendre l'ajout du dépôt.
pub fn fetch_repo_info(repo: &RepoRef, token: Option<&str>) -> Result<RepoInfo, DebloadError> {
    let url = format!("https://api.github.com/repos/{}/{}", repo.owner, repo.repo);

    let mut request = agent()
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = token {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }

    let body = request
        .call()
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(transport_error)?;

    parse_repo_info(&body)
}

/// Un dépôt trouvé par la recherche de GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoHit {
    /// « owner/repo », tel qu'on l'ajoute au catalogue.
    pub slug: String,
    pub description: Option<String>,
    pub stars: u64,
}

/// Nombre de dépôts demandés à chaque recherche.
const SEARCH_SIZE: usize = 10;

/// Décode une réponse de `search/repositories`.
pub fn parse_search(json: &str) -> Result<Vec<RepoHit>, DebloadError> {
    #[derive(Deserialize)]
    struct Raw {
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        full_name: String,
        description: Option<String>,
        stargazers_count: u64,
    }

    let raw: Raw =
        serde_json::from_str(json).map_err(|e| DebloadError::GithubFailed(e.to_string()))?;
    Ok(raw
        .items
        .into_iter()
        .map(|item| RepoHit {
            slug: item.full_name,
            description: item
                .description
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty()),
            stars: item.stargazers_count,
        })
        .collect())
}

/// Cherche des dépôts sur GitHub, les plus étoilés d'abord.
///
/// Une requête de moins de deux caractères ne part pas : elle ne rendrait que
/// du bruit, et l'API de recherche n'accorde que dix appels par minute sans
/// session `gh`. Une seule tentative : on ne relance pas une recherche que
/// l'utilisateur a peut-être déjà remplacée par une autre.
pub fn search_repos(query: &str, token: Option<&str>) -> Result<Vec<RepoHit>, DebloadError> {
    let text = query.trim();
    if text.chars().count() < 2 {
        return Ok(Vec::new());
    }

    let mut request = agent()
        .get("https://api.github.com/search/repositories")
        .query("q", text)
        .query("per_page", SEARCH_SIZE.to_string())
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = token {
        request = request.header("Authorization", &format!("Bearer {token}"));
    }

    let body = match request.call() {
        Ok(mut response) => response
            .body_mut()
            .read_to_string()
            .map_err(|e| DebloadError::GithubFailed(e.to_string()))?,
        Err(ureq::Error::StatusCode(403)) | Err(ureq::Error::StatusCode(429)) => {
            return Err(DebloadError::GithubRateLimited);
        }
        Err(ureq::Error::StatusCode(code)) => {
            return Err(DebloadError::GithubFailed(format!(
                "GitHub a répondu {code}"
            )));
        }
        Err(err) => return Err(transport_error(err)),
    };

    parse_search(&body)
}

/// Une taille d'octets telle qu'on la lit dans une phrase.
pub fn human_size(bytes: u64) -> String {
    const MO: f64 = 1024.0 * 1024.0;
    const GO: f64 = MO * 1024.0;
    let bytes = bytes as f64;

    if bytes >= GO {
        format!("{:.1} Go", bytes / GO).replace('.', ",")
    } else if bytes >= MO {
        format!("{:.0} Mo", bytes / MO)
    } else {
        format!("{:.0} ko", (bytes / 1024.0).max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{CommandOutput, FakeRunner};
    use crate::settings::Platform;

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.to_string(),
            url: format!("https://github.com/o/r/releases/download/v1/{name}"),
            size: 1024,
            sha512: None,
        }
    }

    #[test]
    fn keeps_only_web_addresses_for_a_site() {
        assert_eq!(
            web_homepage("https://localsend.org").as_deref(),
            Some("https://localsend.org")
        );
        assert_eq!(
            web_homepage("  http://example.com/x ").as_deref(),
            Some("http://example.com/x")
        );
        // GitHub laisse écrire un domaine nu : le navigateur, lui, veut un protocole.
        assert_eq!(web_homepage("jan.ai").as_deref(), Some("https://jan.ai"));
        for bad in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://example.org",
            "pas un site",
            "localhost",
            "https://",
            "https://exa mple.org",
        ] {
            assert_eq!(web_homepage(bad), None, "accepté à tort : {bad:?}");
        }
    }

    #[test]
    fn reads_the_repos_of_a_search() {
        // Extrait d'une vraie réponse de `search/repositories`, champs inutiles compris.
        let hits = parse_search(
            r#"{"total_count":2,"incomplete_results":false,"items":[
                {"full_name":"localsend/localsend","name":"localsend","owner":{"login":"localsend"},
                 "description":"An open-source cross-platform alternative to AirDrop",
                 "stargazers_count":61234,"archived":false,"html_url":"https://github.com/localsend/localsend"},
                {"full_name":"someone/thing","name":"thing","owner":{"login":"someone"},
                 "description":"   ","stargazers_count":3,"archived":true}
            ]}"#,
        )
        .unwrap();

        assert_eq!(
            hits,
            vec![
                RepoHit {
                    slug: "localsend/localsend".into(),
                    description: Some(
                        "An open-source cross-platform alternative to AirDrop".into()
                    ),
                    stars: 61234,
                },
                RepoHit {
                    slug: "someone/thing".into(),
                    description: None,
                    stars: 3,
                },
            ]
        );
    }

    #[test]
    fn an_empty_search_yields_nothing() {
        assert_eq!(
            parse_search(r#"{"total_count":0,"incomplete_results":false,"items":[]}"#).unwrap(),
            Vec::new()
        );
    }

    #[test]
    fn a_garbled_search_is_a_github_failure() {
        assert!(matches!(
            parse_search("<html>"),
            Err(DebloadError::GithubFailed(_))
        ));
    }

    #[test]
    fn a_too_short_query_does_not_reach_github() {
        assert_eq!(search_repos(" a ", None).unwrap(), Vec::new());
    }

    #[test]
    fn reads_the_description_and_site_of_a_repo() {
        let info = parse_repo_info(
            r#"{"description":"An open-source alternative to AirDrop","homepage":"https://localsend.org","stargazers_count":1}"#,
        )
        .unwrap();
        assert_eq!(
            info.description.as_deref(),
            Some("An open-source alternative to AirDrop")
        );
        assert_eq!(info.homepage.as_deref(), Some("https://localsend.org"));

        // Rien de déclaré, ou une chaîne vide : rien à montrer.
        let bare = parse_repo_info(r#"{"description":null,"homepage":""}"#).unwrap();
        assert_eq!(bare, RepoInfo::default());
    }

    #[test]
    fn accepts_every_shape_a_repo_reference_takes() {
        let expected = RepoRef {
            owner: "TISEPSE".into(),
            repo: "MailFlow".into(),
        };
        for input in [
            "TISEPSE/MailFlow",
            "https://github.com/TISEPSE/MailFlow",
            "http://github.com/TISEPSE/MailFlow",
            "https://www.github.com/TISEPSE/MailFlow/",
            "https://github.com/TISEPSE/MailFlow.git",
            "git@github.com:TISEPSE/MailFlow.git",
            "  TISEPSE/MailFlow  ",
            // Une URL pointant plus profond ramène quand même au dépôt.
            "https://github.com/TISEPSE/MailFlow/releases/tag/v0.1.8",
        ] {
            assert_eq!(
                parse_repo_ref(input).unwrap(),
                expected,
                "échec sur {input:?}"
            );
        }
    }

    #[test]
    fn rejects_what_is_not_a_repo() {
        for input in [
            "",
            "MailFlow",
            "https://github.com/",
            "/",
            "a/",
            "/b",
            "../etc",
        ] {
            assert!(parse_repo_ref(input).is_err(), "accepté à tort : {input:?}");
        }
    }

    #[test]
    fn strips_the_v_prefix_only_when_a_version_follows() {
        assert_eq!(tag_to_version("v0.1.8"), "0.1.8");
        assert_eq!(tag_to_version("0.1.8"), "0.1.8");
        // « version-finale » n'est pas un numéro : le tag reste intact.
        assert_eq!(tag_to_version("version-finale"), "version-finale");
    }

    #[test]
    fn only_github_hosts_are_downloadable() {
        assert!(is_allowed_download_url(
            "https://github.com/o/r/releases/download/v1/x.deb"
        ));
        assert!(is_allowed_download_url(
            "https://objects.githubusercontent.com/x"
        ));

        for url in [
            "http://github.com/o/r/x.deb", // pas de HTTPS
            "https://evil.com/x.deb",
            "https://github.com.evil.com/x.deb", // suffixe trompeur
            "https://evil.com/?u=github.com",
            "https://github.com@evil.com/x.deb", // hôte réel après @
            "ftp://github.com/x.deb",
        ] {
            assert!(!is_allowed_download_url(url), "accepté à tort : {url}");
        }
    }

    #[test]
    fn proton_downloads_are_allowed_only_under_download() {
        assert!(is_allowed_download_url(
            "https://proton.me/download/pass/linux/proton-pass_1.45.0_amd64.deb"
        ));
        assert!(is_allowed_download_url(
            "https://proton.me/download/PassDesktop/linux/x64/version.json"
        ));
        for url in [
            "https://proton.me/autre/x.deb",
            "https://proton.me/downloadx/x.deb",
            "https://proton.me/download",
            "https://proton.me/download/../autre/x.deb",
            "https://proton.me/download/%2e%2e/autre/x.deb",
            "https://proton.me.evil.com/download/x.deb",
            "https://evil.me/download/x.deb",
            "https://proton.me@evil.me/download/x.deb",
            "http://proton.me/download/x.deb",
        ] {
            assert!(!is_allowed_download_url(url), "accepté à tort : {url}");
        }
    }

    #[test]
    fn the_gh_token_only_goes_to_github() {
        assert!(is_github_url(
            "https://github.com/o/r/releases/download/v1/a.deb"
        ));
        assert!(is_github_url("https://objects.githubusercontent.com/x"));
        assert!(!is_github_url(
            "https://proton.me/download/pass/linux/a.deb"
        ));
        assert!(!is_github_url("https://evil.com/x"));
    }

    #[test]
    fn keeps_the_single_deb_of_a_real_release() {
        // Réponse réelle de l'API pour TISEPSE/MailFlow v0.1.8.
        let body = include_str!("../tests/fixtures/mailflow_release.json");
        let release = parse_release(body).unwrap();

        assert_eq!(release.tag, "v0.1.8");
        assert_eq!(release.version, "0.1.8");
        assert!(!release.prerelease);
        assert_eq!(release.assets.len(), 5);

        let debs = select_deb_assets(&release.assets, "amd64");
        assert_eq!(debs.len(), 1);
        assert_eq!(debs[0].name, "MailFlow_0.1.8_amd64.deb");
        assert!(is_allowed_download_url(&debs[0].url));
    }

    #[test]
    fn reads_a_second_real_release() {
        let body = include_str!("../tests/fixtures/nexus_release.json");
        let release = parse_release(body).unwrap();
        assert_eq!(release.version, "0.0.6");

        let debs = select_deb_assets(&release.assets, "amd64");
        assert_eq!(debs.len(), 1);
        assert_eq!(debs[0].name, "Nexus_0.0.6_amd64.deb");
    }

    #[test]
    fn narrows_several_debs_to_the_host_architecture() {
        let assets = vec![
            asset("app_1.0_amd64.deb"),
            asset("app_1.0_arm64.deb"),
            asset("app_1.0.AppImage"),
        ];
        let debs = select_deb_assets(&assets, "amd64");
        assert_eq!(debs.len(), 1);
        assert_eq!(debs[0].name, "app_1.0_amd64.deb");

        let debs = select_deb_assets(&assets, "arm64");
        assert_eq!(debs[0].name, "app_1.0_arm64.deb");
    }

    #[test]
    fn understands_the_usual_architecture_spellings() {
        let assets = vec![asset("app-x86_64.deb"), asset("app-aarch64.deb")];
        assert_eq!(
            select_deb_assets(&assets, "amd64")[0].name,
            "app-x86_64.deb"
        );
        assert_eq!(
            select_deb_assets(&assets, "arm64")[0].name,
            "app-aarch64.deb"
        );
    }

    #[test]
    fn picks_the_right_deb_among_localsends_two() {
        // Noms réels de la release v1.18.2 de localsend/localsend : ni
        // « amd64 » ni « x86_64 », mais « x86-64 ».
        let assets = vec![
            asset("LocalSend-1.18.2-linux-arm-64.deb"),
            asset("LocalSend-1.18.2-linux-x86-64.deb"),
        ];

        let chosen = select_deb_assets(&assets, "amd64");
        assert_eq!(chosen.len(), 1, "aucun choix à demander pour LocalSend");
        assert_eq!(chosen[0].name, "LocalSend-1.18.2-linux-x86-64.deb");

        assert_eq!(
            select_deb_assets(&assets, "arm64")[0].name,
            "LocalSend-1.18.2-linux-arm-64.deb"
        );
    }

    #[test]
    fn keeps_every_candidate_when_the_architecture_is_not_spelled_out() {
        // Sans mention d'architecture, écarter les fichiers reviendrait à ne
        // rien proposer : on préfère laisser le choix.
        let assets = vec![asset("app-stable.deb"), asset("app-beta.deb")];
        let debs = select_deb_assets(&assets, "amd64");
        assert_eq!(debs.len(), 2);
    }

    #[test]
    fn a_release_without_deb_yields_nothing() {
        let assets = vec![asset("app.AppImage"), asset("app.rpm")];
        assert!(select_deb_assets(&assets, "amd64").is_empty());
    }

    #[test]
    fn each_platform_keeps_only_its_own_files() {
        let assets = vec![
            asset("app_1.0_amd64.deb"),
            asset("app-1.0-x86_64.AppImage"),
            asset("app_1.0_x64.msi"),
            asset("app-1.0.dmg"),
            asset("app-1.0-src.tar.bz2"),
        ];

        let only = |platform| -> Vec<String> {
            select_assets(&assets, "amd64", platform)
                .into_iter()
                .map(|a| a.name)
                .collect()
        };

        assert_eq!(only(Platform::Debian), vec!["app_1.0_amd64.deb"]);
        assert_eq!(only(Platform::LinuxOther), vec!["app-1.0-x86_64.AppImage"]);
        assert_eq!(only(Platform::Windows), vec!["app_1.0_x64.msi"]);
        assert_eq!(only(Platform::MacOs), vec!["app-1.0.dmg"]);
    }

    #[test]
    fn windows_still_sorts_by_architecture() {
        let assets = vec![asset("app_x64.exe"), asset("app_arm64.exe")];

        assert_eq!(
            select_assets(&assets, "amd64", Platform::Windows)[0].name,
            "app_x64.exe"
        );
        assert_eq!(
            select_assets(&assets, "arm64", Platform::Windows)[0].name,
            "app_arm64.exe"
        );
    }

    #[test]
    fn a_release_with_nothing_for_this_platform_comes_back_empty() {
        let assets = vec![asset("app_1.0_amd64.deb")];
        assert!(select_assets(&assets, "amd64", Platform::Windows).is_empty());
    }

    #[test]
    fn the_newest_release_wins_prereleases_included() {
        let body = r#"[
            {"tag_name":"v2.0-beta","prerelease":true,"assets":[]},
            {"tag_name":"v1.0","prerelease":false,"assets":[]}
        ]"#;

        let release = parse_newest_release(body).unwrap();
        assert_eq!(release.tag, "v2.0-beta");
        assert!(release.prerelease);
    }

    #[test]
    fn a_draft_release_is_skipped() {
        let body = r#"[
            {"tag_name":"v3.0","draft":true,"assets":[]},
            {"tag_name":"v2.0","draft":false,"assets":[]}
        ]"#;

        assert_eq!(parse_newest_release(body).unwrap().tag, "v2.0");
    }

    #[test]
    fn an_empty_release_list_is_reported_as_no_release() {
        assert!(matches!(
            parse_newest_release("[]").unwrap_err(),
            DebloadError::NoRelease(_)
        ));
    }

    #[test]
    fn reads_the_host_architecture_from_dpkg() {
        let fake = FakeRunner::new();
        fake.on(
            &["dpkg", "--print-architecture"],
            CommandOutput::ok("amd64\n"),
        );
        assert_eq!(host_architecture(&fake), "amd64");
    }

    #[test]
    fn falls_back_to_amd64_when_dpkg_says_nothing() {
        let fake = FakeRunner::new();
        fake.on(&["dpkg"], CommandOutput::fail(1, ""));
        assert_eq!(host_architecture(&fake), "amd64");
    }

    #[test]
    fn reads_the_gh_session_token_when_there_is_one() {
        let fake = FakeRunner::new();
        fake.on(&["gh", "auth", "token"], CommandOutput::ok("gho_abc123\n"));
        assert_eq!(gh_token(&fake).as_deref(), Some("gho_abc123"));
    }

    #[test]
    fn works_without_gh() {
        let fake = FakeRunner::new();
        fake.on(&["gh"], CommandOutput::fail(1, "gh: command not found"));
        assert_eq!(gh_token(&fake), None);
    }

    /// Un serveur qui envoie ses en-têtes tout de suite, puis son corps
    /// lentement.
    ///
    /// `header_to_body` est la pause entre les deux, `chunk_pause` celle entre
    /// chaque morceau du corps : de quoi rejouer une ligne lente en quelques
    /// centaines de millisecondes au lieu d'une minute. `truncate_at` coupe la
    /// connexion après ce nombre d'octets, en annonçant la taille complète.
    fn slow_server(
        body: Vec<u8>,
        header_to_body: Duration,
        chunk_pause: Duration,
        truncate_at: Option<usize>,
        announce_length: bool,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("écoute locale");
        let port = listener.local_addr().expect("adresse").port();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("connexion");

            // On lit la requête jusqu'à sa ligne vide, sinon la réponse part
            // avant que le client ait fini d'écrire.
            let mut seen = Vec::new();
            let mut byte = [0_u8; 1];
            while stream.read(&mut byte).unwrap_or(0) == 1 {
                seen.push(byte[0]);
                if seen.ends_with(b"\r\n\r\n") {
                    break;
                }
            }

            // Sans `Content-Length`, la fin du corps est la fermeture de la
            // connexion : c'est le cas où un transfert écourté ne ressemble à
            // rien d'anormal, du point de vue du protocole.
            let headers = if announce_length {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\n\r\n",
                    body.len()
                )
            } else {
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\n\r\n"
                    .to_string()
            };
            if stream.write_all(headers.as_bytes()).is_err() {
                return;
            }
            let _ = stream.flush();

            std::thread::sleep(header_to_body);

            let stop = truncate_at.unwrap_or(body.len());
            let chunk = 1024;
            let mut sent = 0;
            while sent < stop {
                let end = (sent + chunk).min(stop);
                if stream.write_all(&body[sent..end]).is_err() {
                    return;
                }
                let _ = stream.flush();
                sent = end;
                if sent < stop {
                    std::thread::sleep(chunk_pause);
                }
            }
            // Fermeture franche : c'est ce que fait un serveur qui lâche en
            // cours de route, et le client ne doit pas la prendre pour une fin.
            drop(stream);
        });

        (format!("http://127.0.0.1:{port}/paquet.deb"), handle)
    }

    /// Un transfert lent va jusqu'au bout, quoi qu'en dise le plafond des
    /// en-têtes.
    ///
    /// La panne : `timeout_recv_response` est documenté comme ne couvrant que
    /// les en-têtes, mais ureq 3.4.0 faisait courir ce budget *à partir* de
    /// leur arrivée — donc pendant tout le corps. MailFlow, 15,8 Mo à
    /// 246 ko/s, demandait 64 secondes et se faisait couper à 60 pile. Le test
    /// qui gardait cette porte vérifiait la configuration de l'agent, pas ce
    /// qu'il faisait : il passait au vert pendant que les téléchargements
    /// mouraient. Celui-ci lit les octets.
    #[test]
    fn a_slow_body_outlives_the_header_deadline() {
        let body = vec![7_u8; 8 * 1024];
        let (url, server) = slow_server(
            body.clone(),
            Duration::from_millis(300),
            Duration::from_millis(40),
            None,
            true,
        );

        let agent = build_download_agent(Duration::from_millis(200));
        let dir = std::env::temp_dir().join(format!("debload-lent-{}", std::process::id()));
        let destination = dir.join("paquet.deb");

        let outcome = fetch_to_file(
            &agent,
            &url,
            body.len() as u64,
            &destination,
            None,
            None,
            &|_, _, _| {},
        );
        server.join().expect("serveur");

        assert!(
            outcome.is_ok(),
            "un corps lent ne doit pas être coupé : {outcome:?}"
        );
        assert_eq!(
            std::fs::read(&destination).expect("fichier").len(),
            body.len(),
            "le paquet doit être complet"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Une fin prématurée qui ne ressemble à rien d'anormal est quand même
    /// refusée.
    ///
    /// Le serveur n'annonce pas de taille : la fin du corps, c'est la
    /// fermeture de la connexion. La lecture rend alors zéro sans erreur, et
    /// Debload renvoyait `Ok` sur un paquet incomplet — le cache gardait trois
    /// mégaoctets sous le nom d'une release entière. Seule la taille annoncée
    /// par la release permet de trancher.
    /// L'empreinte SHA-512 de « abc », valeur de référence de la norme FIPS 180-2.
    const ABC_SHA512: &str = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";

    /// Sert « abc » et le récupère en attendant cette empreinte.
    fn fetch_abc(expected: &str, tag: &str) -> (Result<(), DebloadError>, std::path::PathBuf) {
        let body = b"abc".to_vec();
        let (url, server) = slow_server(
            body.clone(),
            Duration::from_millis(0),
            Duration::from_millis(0),
            None,
            true,
        );
        let agent = build_download_agent(Duration::from_secs(5));
        let dir = std::env::temp_dir().join(format!("debload-{tag}-{}", std::process::id()));
        let destination = dir.join("paquet.deb");

        let outcome = fetch_to_file(
            &agent,
            &url,
            body.len() as u64,
            &destination,
            None,
            Some(expected),
            &|_, _, _| {},
        );
        server.join().expect("serveur");
        (outcome, destination)
    }

    #[test]
    fn a_file_matching_its_published_checksum_is_kept() {
        // Proton écrit l'empreinte en minuscules ; une majuscule ne doit pas
        // faire échouer un fichier pourtant intact.
        let (outcome, destination) = fetch_abc(&ABC_SHA512.to_uppercase(), "empreinte-ok");
        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(std::fs::read(&destination).unwrap(), b"abc");
        let _ = std::fs::remove_dir_all(destination.parent().unwrap());
    }

    #[test]
    fn a_file_with_the_wrong_checksum_is_refused_and_erased() {
        let wrong = ABC_SHA512.replace('d', "e");
        let (outcome, destination) = fetch_abc(&wrong, "empreinte-ko");

        assert!(
            matches!(outcome, Err(DebloadError::ChecksumMismatch(_))),
            "{outcome:?}"
        );
        assert!(
            !destination.exists(),
            "le fichier refusé ne doit pas rester"
        );
        assert!(!partial_path(&destination).exists());
        let _ = std::fs::remove_dir_all(destination.parent().unwrap());
    }

    #[test]
    fn a_short_body_is_refused_even_when_the_protocol_is_content() {
        let body = vec![3_u8; 8 * 1024];
        let (url, server) = slow_server(
            body.clone(),
            Duration::from_millis(0),
            Duration::from_millis(0),
            Some(body.len() / 2),
            false,
        );

        let agent = build_download_agent(Duration::from_secs(5));
        let dir = std::env::temp_dir().join(format!("debload-court-{}", std::process::id()));
        let destination = dir.join("paquet.deb");

        let outcome = fetch_to_file(
            &agent,
            &url,
            body.len() as u64,
            &destination,
            None,
            None,
            &|_, _, _| {},
        );
        server.join().expect("serveur");

        match outcome {
            Err(DebloadError::Truncated { expected, received }) => {
                assert_eq!(expected, body.len() as u64);
                assert_eq!(received, (body.len() / 2) as u64);
            }
            other => panic!("un corps écourté doit être refusé, obtenu : {other:?}"),
        }

        assert!(
            !destination.exists(),
            "aucun paquet tronqué ne doit rester sous le nom du vrai"
        );
        assert!(
            !partial_path(&destination).exists(),
            "le fichier de réception doit être effacé"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Une connexion coupée en pleine descente ne laisse rien derrière elle.
    ///
    /// Ici le serveur avait annoncé sa taille, et ureq voit bien la
    /// déconnexion : l'erreur n'a jamais manqué. Ce qui manquait, c'est le
    /// ménage — le fichier à moitié écrit restait sous le nom du paquet
    /// complet, prêt à être pris pour lui.
    #[test]
    fn a_broken_transfer_leaves_no_file_behind() {
        let body = vec![5_u8; 8 * 1024];
        let (url, server) = slow_server(
            body.clone(),
            Duration::from_millis(0),
            Duration::from_millis(0),
            Some(body.len() / 2),
            true,
        );

        let agent = build_download_agent(Duration::from_secs(5));
        let dir = std::env::temp_dir().join(format!("debload-rompu-{}", std::process::id()));
        let destination = dir.join("paquet.deb");

        let outcome = fetch_to_file(
            &agent,
            &url,
            body.len() as u64,
            &destination,
            None,
            None,
            &|_, _, _| {},
        );
        server.join().expect("serveur");

        assert!(
            outcome.is_err(),
            "une connexion coupée doit remonter une erreur"
        );
        assert!(
            !destination.exists(),
            "aucun paquet tronqué ne doit rester sous le nom du vrai"
        );
        assert!(
            !partial_path(&destination).exists(),
            "le fichier de réception doit être effacé"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Un téléchargement dure ce qu'il dure.
    ///
    /// Un plafond global sur l'agent de téléchargement coupait les gros
    /// paquets en pleine descente : c'est la panne que ce test interdit de
    /// réintroduire.
    ///
    /// Il ne garde qu'une intention, et ne suffit pas : il a laissé passer la
    /// coupure à soixante secondes, parce qu'un réglage bien écrit peut se
    /// comporter autrement qu'annoncé. Ce que fait vraiment l'agent se vérifie
    /// dans `a_slow_body_outlives_the_header_deadline`.
    #[test]
    fn a_download_is_never_cut_short_by_a_deadline() {
        let timeouts = download_agent().config().timeouts();
        assert_eq!(
            timeouts.global, None,
            "un plafond global tuerait le transfert"
        );
        assert_eq!(timeouts.per_call, None);
        assert_eq!(timeouts.recv_body, None);
        // La mise en relation, elle, reste bornée : sans quoi une machine
        // hors réseau resterait bloquée pour toujours.
        assert!(timeouts.connect.is_some());
        assert!(timeouts.recv_response.is_some());
    }

    #[test]
    fn sizes_read_like_a_sentence() {
        assert_eq!(human_size(248_479_282), "237 Mo");
        assert_eq!(human_size(2 * 1024 * 1024 * 1024), "2,0 Go");
        assert_eq!(human_size(4096), "4 ko");
        // Jamais « 0 ko » : quelques octets sont déjà quelque chose.
        assert_eq!(human_size(12), "1 ko");
    }

    #[test]
    fn a_download_label_reads_without_a_dash() {
        assert_eq!(
            download_label("paquet", 12 * 1024 * 1024, 80 * 1024 * 1024),
            "Téléchargement du paquet : 12 Mo sur 80 Mo"
        );
        // Sans taille annoncée, on dit ce qui est arrivé.
        assert_eq!(
            download_label("fichier", 12 * 1024 * 1024, 0),
            "Téléchargement du fichier : 12 Mo reçus"
        );
    }

    /// Les appels d'API, à l'inverse, gardent leur plafond.
    #[test]
    fn an_api_call_still_gives_up_after_thirty_seconds() {
        assert_eq!(
            agent().config().timeouts().global,
            Some(Duration::from_secs(30))
        );
    }
}
