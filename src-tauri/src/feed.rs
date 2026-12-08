//! Les flux de versions des sources officielles hors GitHub.
//!
//! Certains éditeurs ne publient pas leurs paquets Linux sur GitHub mais les
//! servent eux-mêmes, en décrivant chaque version dans un fichier lisible par
//! un programme. Ce module traduit un tel fichier en `Release` ordinaire : la
//! suite (choix du fichier, comparaison des versions, installation) ne fait
//! alors aucune différence entre les deux sources.
//!
//! Seul le format de Proton est connu pour l'instant. Un flux ne vient que du
//! catalogue livré avec Debload, et son adresse doit passer la même liste
//! blanche que les téléchargements.

use serde::Deserialize;

use crate::error::DebloadError;
use crate::github::{agent, is_allowed_download_url, transport_error, Asset, Release};

/// Le fichier `version.json` de Proton, réduit à ce qui sert.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ProtonFeed {
    releases: Vec<ProtonRelease>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ProtonRelease {
    category_name: String,
    version: String,
    #[serde(default)]
    release_date: Option<String>,
    /// La part des utilisateurs à qui Proton propose déjà cette version :
    /// 0,05 pour 5 %, 1 pour tous.
    rollout_percentage: f64,
    #[serde(default)]
    file: Vec<ProtonFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ProtonFile {
    url: String,
    #[serde(default)]
    sha512_check_sum: Option<String>,
}

/// Retient, dans un flux de Proton, la version à proposer.
///
/// La plus récente des versions stables entièrement déployées, ou des bêtas
/// aussi quand l'utilisateur accepte les préversions. Une version encore en
/// déploiement progressif est ignorée : Proton ne la propose pas encore à tout
/// le monde, Debload n'a pas à la devancer.
pub fn parse_proton(json: &str, include_beta: bool) -> Result<Release, DebloadError> {
    let feed: ProtonFeed = serde_json::from_str(json)
        .map_err(|e| DebloadError::FeedFailed(format!("flux illisible : {e}")))?;

    let chosen = feed
        .releases
        .into_iter()
        .filter(|r| r.rollout_percentage >= 1.0)
        .find(|r| match r.category_name.as_str() {
            "Stable" => true,
            "Beta" => include_beta,
            _ => false,
        })
        .ok_or_else(|| DebloadError::NoRelease("le flux officiel".to_string()))?;

    let assets = chosen
        .file
        .into_iter()
        .filter_map(|file| {
            let name = file
                .url
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())?
                .to_string();
            Some(Asset {
                name,
                url: file.url,
                // Le flux ne la donne pas : le serveur l'annoncera.
                size: 0,
                sha512: file
                    .sha512_check_sum
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            })
        })
        .collect();

    Ok(Release {
        tag: chosen.version.clone(),
        version: chosen.version,
        published_at: chosen.release_date,
        prerelease: chosen.category_name == "Beta",
        assets,
    })
}

/// Interroge le flux de Proton à cette adresse.
///
/// Le jeton `gh` ne part jamais ici : il n'ouvre que GitHub. Une seule
/// tentative, comme pour la fiche d'un dépôt : la vérification suivante
/// reprendra d'elle-même.
pub fn fetch_proton(url: &str, include_beta: bool) -> Result<Release, DebloadError> {
    if !is_allowed_download_url(url) {
        return Err(DebloadError::UntrustedUrl(url.to_string()));
    }

    let body = match agent().get(url).header("Accept", "application/json").call() {
        Ok(mut response) => response
            .body_mut()
            .read_to_string()
            .map_err(|e| DebloadError::FeedFailed(e.to_string()))?,
        Err(ureq::Error::StatusCode(code)) => {
            return Err(DebloadError::FeedFailed(format!(
                "le flux a répondu {code}"
            )));
        }
        Err(err) => {
            return Err(match transport_error(err) {
                DebloadError::GithubFailed(m) => DebloadError::FeedFailed(m),
                other => other,
            })
        }
    };

    parse_proton(&body, include_beta)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un extrait du vrai flux de Proton Pass, relevé le 8 décembre 2026, en
    /// tête duquel on a glissé une bêta et une version en déploiement.
    const FEED: &str = r#"{
      "Releases": [
        {
          "CategoryName": "Beta",
          "Version": "1.46.0-beta.1",
          "ReleaseDate": "2026-12-06T10:00:00Z",
          "RolloutPercentage": 1,
          "File": [
            { "Url": "https://proton.me/download/pass/linux/proton-pass_1.46.0-beta.1_amd64.deb",
              "Sha512CheckSum": "aa", "Args": "", "Identifier": ".deb (Ubuntu/Debian)" }
          ]
        },
        {
          "CategoryName": "Stable",
          "Version": "1.45.1",
          "ReleaseDate": "2026-12-05T10:00:00Z",
          "RolloutPercentage": 0.5,
          "File": [
            { "Url": "https://proton.me/download/pass/linux/proton-pass_1.45.1_amd64.deb",
              "Sha512CheckSum": "bb", "Args": "", "Identifier": ".deb (Ubuntu/Debian)" }
          ]
        },
        {
          "CategoryName": "Stable",
          "Version": "1.45.0",
          "ReleaseDate": "2026-12-01T17:52:20Z",
          "RolloutPercentage": 1,
          "File": [
            {
              "Url": "https://proton.me/download/pass/linux/proton-pass_1.45.0_amd64.deb",
              "Sha512CheckSum": "50a97afde730759ea0f753be3050b3bcd8aadf366a0846defa7c094d87f467d15f4c663075303757a4cc0b8401620047c5220d23030ebfd3f555a36960d7cb79",
              "Args": "",
              "Identifier": ".deb (Ubuntu/Debian)"
            },
            {
              "Url": "https://proton.me/download/pass/linux/proton-pass-1.45.0-1.x86_64.rpm",
              "Sha512CheckSum": "fc070104521271707b30ac55e2672f28cddb1dd145bb7f40b6871c891605f42e186bc19cbc9e5fddfac5c2dc1ff30f03499f82605b0ebe9afed7ca5b5354a4e1",
              "Args": "",
              "Identifier": ".rpm (Fedora/RHEL)"
            }
          ]
        }
      ]
    }"#;

    #[test]
    fn keeps_the_newest_stable_version_offered_to_everyone() {
        let release = parse_proton(FEED, false).unwrap();

        assert_eq!(release.version, "1.45.0");
        assert_eq!(release.tag, "1.45.0");
        assert!(!release.prerelease);
        assert_eq!(
            release.published_at.as_deref(),
            Some("2026-12-01T17:52:20Z")
        );

        let names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "proton-pass_1.45.0_amd64.deb",
                "proton-pass-1.45.0-1.x86_64.rpm"
            ]
        );
        assert_eq!(
            release.assets[0].url,
            "https://proton.me/download/pass/linux/proton-pass_1.45.0_amd64.deb"
        );
        assert!(release.assets[0]
            .sha512
            .as_deref()
            .unwrap()
            .starts_with("50a97afd"));
        assert_eq!(release.assets[0].size, 0);
    }

    #[test]
    fn takes_the_beta_only_when_prereleases_are_wanted() {
        let release = parse_proton(FEED, true).unwrap();
        assert_eq!(release.version, "1.46.0-beta.1");
        assert!(release.prerelease);
    }

    #[test]
    fn a_feed_without_any_suitable_version_has_no_release() {
        let feed = r#"{"Releases":[{"CategoryName":"Stable","Version":"2.0.0","RolloutPercentage":0.05,"File":[]}]}"#;
        assert!(matches!(
            parse_proton(feed, true),
            Err(DebloadError::NoRelease(_))
        ));
        assert!(matches!(
            parse_proton(r#"{"Releases":[]}"#, false),
            Err(DebloadError::NoRelease(_))
        ));
    }

    #[test]
    fn a_garbled_feed_is_a_feed_failure() {
        assert!(matches!(
            parse_proton("<html>", false),
            Err(DebloadError::FeedFailed(_))
        ));
    }

    #[test]
    fn a_feed_outside_the_allowed_sources_is_never_fetched() {
        assert!(matches!(
            fetch_proton("https://evil.me/download/version.json", false),
            Err(DebloadError::UntrustedUrl(_))
        ));
        assert!(matches!(
            fetch_proton("https://proton.me/autre/version.json", false),
            Err(DebloadError::UntrustedUrl(_))
        ));
    }

    /// Le vrai flux et le vrai paquet de Proton Pass : lancé à la main, avec
    /// `cargo test -- --ignored proton`, car il télécharge une centaine de Mo.
    #[test]
    #[ignore]
    fn the_real_proton_pass_feed_and_package() {
        let release = fetch_proton(
            "https://proton.me/download/PassDesktop/linux/x64/version.json",
            false,
        )
        .expect("flux réel");
        let deb = release
            .assets
            .iter()
            .find(|a| a.name.ends_with(".deb"))
            .expect("un .deb");
        assert!(deb.sha512.is_some());
        assert_eq!(
            crate::repo_ops::package_from_deb(&deb.name).as_deref(),
            Some("proton-pass")
        );

        let dir = std::env::temp_dir().join(format!("debload-proton-{}", std::process::id()));
        let destination = dir.join(&deb.name);
        // Un jeton passé ici ne doit pas partir chez Proton : le téléchargement
        // l'écarte de lui-même.
        crate::github::download(deb, &destination, Some("jeton-factice"), &|_, _, _| {})
            .expect("téléchargement vérifié");
        assert!(destination.metadata().unwrap().len() > 1_000_000);
        println!("Proton Pass {} : {} vérifié", release.version, deb.name);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
