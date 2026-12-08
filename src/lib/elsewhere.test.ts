import { describe, expect, it } from "vitest";

import { elsewhereLabel } from "./elsewhere";

describe("elsewhereLabel", () => {
  it("dit d'où vient le logiciel et sa version", () => {
    expect(
      elsewhereLabel({
        source: "apt",
        version: "2.1.332-1",
        location: "/usr/bin/claude",
      }),
    ).toBe("Déjà installé (paquet Debian, 2.1.332-1)");
  });

  it("dit « paquet Debian » sans version quand dpkg ne la donne pas", () => {
    expect(
      elsewhereLabel({ source: "apt", version: null, location: null }),
    ).toBe("Déjà installé (paquet Debian)");
  });

  it("se contente de la source quand la version manque", () => {
    expect(
      elsewhereLabel({ source: "snap", version: null, location: null }),
    ).toBe("Déjà installé via snap");
  });

  it("reste prudent quand la source est inconnue", () => {
    expect(
      elsewhereLabel({ source: null, version: null, location: "~/bin/outil" }),
    ).toBe("Déjà présent sur ce système");
  });
});
