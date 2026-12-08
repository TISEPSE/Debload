import { DownloadSimple, Plus, Star } from "@phosphor-icons/react";

import { Avatar } from "./Avatar";
import { SkeletonRows } from "./SkeletonRows";
import type { RepoHit } from "../lib/types";

interface GithubResultsProps {
  /** Ce qui a été cherché, tel que tapé. */
  query: string;
  /** `null` tant que GitHub n'a pas répondu. */
  hits: RepoHit[] | null;
  error: string | null;
  /** Vrai pendant qu'un résultat est ajouté : on ne l'envoie pas deux fois. */
  busy: boolean;
  onInstall: (slug: string) => void;
  onAdd: (slug: string) => void;
}

/** 61234 se lit « 61,2 k » : la précision n'apporte rien ici. */
function formatStars(stars: number): string {
  if (stars < 1000) return String(stars);
  return `${(stars / 1000).toLocaleString("fr-FR", { maximumFractionDigits: 1 })} k`;
}

/**
 * Ce que GitHub propose quand le catalogue ne connaît rien sous ce nom.
 *
 * Chaque résultat s'installe ou s'ajoute comme un dépôt collé dans la fenêtre
 * d'ajout : c'est le même geste, seule la façon de trouver le dépôt change.
 */
export function GithubResults({
  query,
  hits,
  error,
  busy,
  onInstall,
  onAdd,
}: GithubResultsProps) {
  return (
    <section className="gh-results" aria-labelledby="gh-results-title">
      <p className="empty">Rien dans le catalogue pour « {query} ».</p>
      <h2 id="gh-results-title" className="suggestions__title">
        Sur GitHub
      </h2>

      {error ? (
        <p className="result result--error">{error}</p>
      ) : hits === null ? (
        <SkeletonRows label="Recherche sur GitHub…" count={3} layout="cards" />
      ) : hits.length === 0 ? (
        <p className="empty">GitHub ne trouve aucun dépôt non plus.</p>
      ) : (
        <ul className="tile-grid tile-grid--repos">
          {hits.map((hit) => (
            <li key={hit.slug}>
              <article className="tile">
                <header className="tile__header">
                  <Avatar owner={hit.slug.split("/")[0]} large />
                  <div className="tile__identity">
                    <span className="tile__name" title={hit.slug}>
                      {hit.slug}
                    </span>
                    <span className="tile__meta">
                      <span className="tile__version">
                        <Star size={13} aria-hidden="true" />
                        {formatStars(hit.stars)}
                      </span>
                    </span>
                  </div>
                </header>

                {hit.description && (
                  <p className="tile__description">{hit.description}</p>
                )}

                <div className="tile__footer gh-results__actions">
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={busy}
                    aria-label={`Installer ${hit.slug}`}
                    onClick={() => onInstall(hit.slug)}
                  >
                    <DownloadSimple size={16} aria-hidden="true" />
                    Installer
                  </button>
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={busy}
                    aria-label={`Ajouter ${hit.slug}`}
                    onClick={() => onAdd(hit.slug)}
                  >
                    <Plus size={16} aria-hidden="true" />
                    Ajouter
                  </button>
                </div>
              </article>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
