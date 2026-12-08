import type { Elsewhere } from "./types";

/**
 * Ce qu'une carte dit d'un logiciel déjà présent sans Debload.
 *
 * Debload ne prétend pas que c'est le même logiciel : seulement que quelque
 * chose porte déjà ce nom ici, et d'où cela vient quand on le sait.
 */
export function elsewhereLabel(found: Elsewhere): string {
  // « via apt » laissait croire que le logiciel venait des dépôts d'Ubuntu.
  // dpkg ne dit pas d'où vient un paquet, seulement qu'il est là : un `.deb`
  // de GitHub passe par lui tout autant.
  if (found.source === "apt") {
    return found.version
      ? `Déjà installé (paquet Debian, ${found.version})`
      : "Déjà installé (paquet Debian)";
  }
  const version = found.version ? ` (${found.version})` : "";
  if (found.source) return `Déjà installé via ${found.source}${version}`;
  return `Déjà présent sur ce système${version}`;
}
