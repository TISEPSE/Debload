import { describe, expect, it } from "vitest";
import { formatError } from "./api";

describe("formatError", () => {
  it("dit qu'un fichier altéré a été refusé", () => {
    expect(
      formatError({ code: "checksum_mismatch", detail: "proton-pass_1.45.0_amd64.deb" }),
    ).toBe(
      "Le fichier reçu ne correspond pas à l'empreinte publiée (proton-pass_1.45.0_amd64.deb). Il a été supprimé.",
    );
  });

  it("parle de la source officielle, pas de GitHub, quand son flux échoue", () => {
    const message = formatError({ code: "feed_failed", detail: "le flux a répondu 503" });
    expect(message).toBe("Source officielle injoignable : le flux a répondu 503");
    expect(message).not.toMatch(/github/i);
  });

  it("présente une annulation sans dramatiser", () => {
    const message = formatError({ code: "auth_cancelled" });
    expect(message).toBe("Authentification annulée.");
    expect(message).not.toMatch(/erreur|échec/i);
  });

  it("explique le verrou dpkg", () => {
    expect(formatError({ code: "dpkg_locked" })).toMatch(/opération apt est en cours/);
  });

  it("nomme le paquet protégé", () => {
    expect(formatError({ code: "protected_package", detail: "bash" })).toMatch(/bash/);
  });

  it("remonte le message brut d'apt", () => {
    expect(formatError({ code: "command_failed", detail: "E: libfoo introuvable" })).toBe(
      "E: libfoo introuvable",
    );
  });

  it("dit ce qu'une panne de transfert veut dire", () => {
    // Le code `io` remontait jusqu'ici sans traduction : l'utilisateur ne
    // lisait qu'« une erreur inattendue » là où le téléchargement avait cassé.
    expect(formatError({ code: "io", detail: "timed out" })).toMatch(
      /transfert s'est interrompu.*timed out/,
    );
    expect(formatError({ code: "io", detail: "" })).toBe("Le transfert s'est interrompu.");
  });

  it("chiffre ce qui manque à un téléchargement coupé", () => {
    // 15,8 Mo annoncés, 12,8 reçus : c'est la coupure à 60 secondes qui
    // frappait MailFlow. Dire « erreur système » n'aidait personne.
    const message = formatError({
      code: "truncated",
      detail: { expected: 15_814_190, received: 12_776_214 },
    });
    expect(message).toMatch(/12 Mo reçus sur 15 Mo/);
    expect(message).toMatch(/réessaie/);
  });

  it("reste lisible face à une erreur inconnue", () => {
    expect(formatError(new Error("boum"))).toMatch(/inattendue/);
  });
});
