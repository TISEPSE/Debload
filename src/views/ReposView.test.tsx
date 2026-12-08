import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const {
  listRepos,
  refreshRepo,
  addRepo,
  removeRepo,
  prepareFromRepo,
  downloadFromRepo,
  installDeb,
  installFile,
  uninstallRepo,
  searchGithub,
  listen,
} = vi.hoisted(() => ({
  listRepos: vi.fn(),
  refreshRepo: vi.fn(),
  addRepo: vi.fn(),
  removeRepo: vi.fn(),
  prepareFromRepo: vi.fn(),
  downloadFromRepo: vi.fn(),
  installDeb: vi.fn(),
  installFile: vi.fn(),
  uninstallRepo: vi.fn(),
  searchGithub: vi.fn(),
  listen: vi.fn(),
}));

vi.mock("../lib/api", async () => {
  const actual =
    await vi.importActual<typeof import("../lib/api")>("../lib/api");
  return {
    ...actual,
    listRepos: () => listRepos(),
    refreshRepo: (s: string, force?: boolean) => refreshRepo(s, force),
    addRepo: (i: string) => addRepo(i),
    removeRepo: (s: string) => removeRepo(s),
    prepareFromRepo: (s: string, a: string | null) => prepareFromRepo(s, a),
    downloadFromRepo: (s: string, a: string | null) => downloadFromRepo(s, a),
    installDeb: (p: string) => installDeb(p),
    installFile: (p: string, slug: string) => installFile(p, slug),
    uninstallRepo: (s: string, purge: boolean) => uninstallRepo(s, purge),
    searchGithub: (q: string) => searchGithub(q),
  };
});
vi.mock("@tauri-apps/api/event", () => ({ listen }));

import { ReposView } from "./ReposView";
import { QueueProvider, useQueueRunner } from "../lib/queueRunner";
import type { Environment } from "../lib/types";

/**
 * Monte la vue comme l'application le fait : la file vit au-dessus, dans un
 * composant que changer d'onglet ne démonte pas.
 */
function Harness({
  environment,
  showRepos = true,
}: {
  environment: Environment;
  showRepos?: boolean;
}) {
  const [token, setToken] = useState(0);
  const queue = useQueueRunner(environment.canInstall, () =>
    setToken((n) => n + 1),
  );
  return (
    <QueueProvider value={queue}>
      {showRepos ? (
        <ReposView environment={environment} refreshToken={token} />
      ) : (
        <p>Un autre onglet</p>
      )}
    </QueueProvider>
  );
}

/** Un environnement Debian : Debload y installe pour de bon. */
const debian: Environment = {
  settings: {
    platform: "debian",
    includePrereleases: false,
    // Les tests ne doivent pas dépendre d'un minuteur qui se déclenche.
    autoRefreshMinutes: 0,
    cacheMinutes: 60,
    useGhToken: true,
    theme: "system",
  },
  detected: "debian",
  canInstall: true,
  managesApps: true,
};

const windows: Environment = {
  ...debian,
  settings: { ...debian.settings, platform: "windows" },
  detected: "windows",
  canInstall: false,
  // Windows tient sa propre liste : la base de registre.
  managesApps: true,
};

const row = {
  slug: "TISEPSE/MailFlow",
  owner: "TISEPSE",
  repo: "MailFlow",
  label: "MailFlow",
  description: "Tri Gmail",
  package: "mail-flow",
  installed: "0.1.8",
  removable: true,
  bundled: true,
  elsewhere: null,
};

/** La meme ligne, mais rien d'installe : c'est la qu'on installe. */
const fresh = { ...row, package: null, installed: null, removable: false };

const rel = {
  slug: row.slug,
  tag: "v0.1.9",
  version: "0.1.9",
  publishedAt: null,
  prerelease: false,
  assets: [
    { name: "MailFlow_0.1.9_amd64.deb", url: "https://github.com/x", size: 1 },
  ],
  updateAvailable: true,
  checkedAt: Math.floor(Date.now() / 1000),
  stale: false,
  installable: true,
};

const info = {
  package: "mail-flow",
  version: "0.1.9",
  architecture: "amd64",
  installedSizeKb: 1024,
  summary: "Tri Gmail",
  description: "",
  maintainer: null,
  sourcePath: "/cache/MailFlow_0.1.9_amd64.deb",
  alreadyInstalled: "0.1.8",
};

describe("ReposView", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    listen.mockResolvedValue(() => {});
    listRepos.mockResolvedValue([row]);
    refreshRepo.mockResolvedValue(rel);
    searchGithub.mockResolvedValue([]);
  });

  it("affiche le catalogue livré puis complète chaque ligne", async () => {
    render(<Harness environment={debian} />);

    await waitFor(() => expect(screen.getByText("MailFlow")).toBeTruthy());
    await waitFor(() =>
      expect(screen.getByText(/v0\.1\.9 disponible/)).toBeTruthy(),
    );
    // Le premier passage se contente du cache du backend.
    expect(refreshRepo).toHaveBeenCalledWith("TISEPSE/MailFlow", false);
  });

  it("range les dépôts en cartes, comme l'onglet npm", async () => {
    const { container } = render(<Harness environment={debian} />);
    await screen.findByText("MailFlow");
    expect(container.querySelector(".tile-grid > li > .tile")).not.toBeNull();
    expect(container.querySelector("ul.packages")).toBeNull();
  });

  it("n'interroge que quatre dépôts à la fois", async () => {
    const many = Array.from({ length: 12 }, (_, n) => ({
      ...row,
      slug: `TISEPSE/App${n}`,
      label: `App${n}`,
    }));
    listRepos.mockResolvedValue(many);

    let inFlight = 0;
    let peak = 0;
    refreshRepo.mockImplementation(async (slug: string) => {
      inFlight += 1;
      peak = Math.max(peak, inFlight);
      await new Promise((resolve) => setTimeout(resolve, 1));
      inFlight -= 1;
      return { ...rel, slug };
    });

    render(<Harness environment={debian} />);

    await waitFor(() => expect(refreshRepo).toHaveBeenCalledTimes(12));
    expect(peak).toBeLessThanOrEqual(4);
  });

  it("laisse les autres lignes vivre quand un dépôt échoue", async () => {
    listRepos.mockResolvedValue([
      row,
      { ...row, slug: "TISEPSE/Nexus", label: "Nexus" },
    ]);
    refreshRepo.mockImplementation((slug: string) =>
      slug === "TISEPSE/Nexus"
        ? Promise.reject({ code: "no_release", detail: "TISEPSE/Nexus" })
        : Promise.resolve(rel),
    );

    render(<Harness environment={debian} />);

    await waitFor(() =>
      expect(screen.getByText(/v0\.1\.9 disponible/)).toBeTruthy(),
    );
    expect(screen.getByText(/n'a publié aucune release/i)).toBeTruthy();
  });

  it("reprend seul après une panne réseau, sans rien demander", async () => {
    vi.useFakeTimers();
    try {
      refreshRepo
        .mockRejectedValueOnce({ code: "offline", detail: "résolution du nom" })
        .mockResolvedValue(rel);

      render(<Harness environment={debian} />);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(screen.getByText(/nouvelle tentative automatique/i)).toBeTruthy();
      // Aucun lien à cliquer : l'attente est prise en charge.
      expect(screen.queryByRole("button", { name: /réessayer/i })).toBeNull();

      // Le temps de l'attente programmée passe, la ligne se corrige seule.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2_500);
      });
      expect(screen.getByText(/v0\.1\.9 disponible/)).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("installe d'un seul clic, sans rien demander de plus", async () => {
    prepareFromRepo.mockResolvedValue(info);
    installDeb.mockResolvedValue({
      package: "mail-flow",
      version: "0.1.9",
      launchable: true,
    });

    render(<Harness environment={debian} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /mettre à jour/i }),
    );

    await waitFor(() =>
      expect(installDeb).toHaveBeenCalledWith(
        "/cache/MailFlow_0.1.9_amd64.deb",
      ),
    );
    // Aucune carte de confirmation ne s'est interposée.
    expect(screen.queryByText(/déjà installée/i)).toBeNull();
  });

  it("installe aussi là où apt n'existe pas, par l'installeur du système", async () => {
    downloadFromRepo.mockResolvedValue(
      "C:\Users\b\Downloads\MailFlow-setup.exe",
    );
    installFile.mockResolvedValue(undefined);

    render(<Harness environment={windows} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /mettre à jour/i }),
    );

    await waitFor(() =>
      expect(installFile).toHaveBeenCalledWith(
        "C:\Users\b\Downloads\MailFlow-setup.exe",
        "TISEPSE/MailFlow",
      ),
    );
    // apt n'a rien à faire ici, et le .deb non plus.
    expect(installDeb).not.toHaveBeenCalled();
    expect(prepareFromRepo).not.toHaveBeenCalled();
  });

  it("dit où le fichier est resté quand rien ne sait l'installer", async () => {
    listRepos.mockResolvedValue([fresh]);
    refreshRepo.mockResolvedValue({
      ...rel,
      installable: false,
      updateAvailable: false,
    });
    downloadFromRepo.mockResolvedValue(
      "/home/b/Téléchargements/MailFlow.tar.gz",
    );
    installFile.mockRejectedValue({
      code: "not_installable",
      detail: "MailFlow.tar.gz",
    });

    render(<Harness environment={windows} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /télécharger/i }),
    );

    await waitFor(() =>
      expect(
        screen.getByText("/home/b/Téléchargements/MailFlow.tar.gz"),
      ).toBeTruthy(),
    );
    expect(installDeb).not.toHaveBeenCalled();
  });

  it("désinstalle depuis la ligne, après confirmation", async () => {
    // La ligne est à jour : le seul geste qu'elle propose est de la retirer.
    refreshRepo.mockResolvedValue({ ...rel, updateAvailable: false });
    uninstallRepo.mockResolvedValue({
      package: "mail-flow",
      version: "0.1.8",
      launchable: false,
    });

    render(<Harness environment={debian} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /désinstaller/i }),
    );

    // Rien ne part sans confirmation.
    expect(uninstallRepo).not.toHaveBeenCalled();
    expect(screen.getByText(/désinstaller mailflow \?/i)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: /confirmer/i }));

    // L'interface ne connaît que le dépôt : c'est le backend qui retrouve ce
    // qu'il a posé sur ce système-là.
    await waitFor(() =>
      expect(uninstallRepo).toHaveBeenCalledWith("TISEPSE/MailFlow", false),
    );

    // Le catalogue est relu, et la ligne revérifiée sans repasser par GitHub :
    // sans cela elle continuerait d'annoncer la version qu'elle n'a plus.
    await waitFor(() => expect(listRepos).toHaveBeenCalledTimes(2));
    expect(refreshRepo).toHaveBeenLastCalledWith("TISEPSE/MailFlow", false);
  });

  it("laisse renoncer à une désinstallation", async () => {
    refreshRepo.mockResolvedValue({ ...rel, updateAvailable: false });

    render(<Harness environment={debian} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /désinstaller/i }),
    );
    fireEvent.click(screen.getByRole("button", { name: /annuler/i }));

    await waitFor(() =>
      expect(screen.queryByText(/désinstaller mailflow \?/i)).toBeNull(),
    );
    expect(uninstallRepo).not.toHaveBeenCalled();
  });

  it("garde la sortie du désinstalleur quand il échoue", async () => {
    refreshRepo.mockResolvedValue({ ...rel, updateAvailable: false });
    uninstallRepo.mockRejectedValue({
      code: "protected_package",
      detail: "mail-flow",
    });

    render(<Harness environment={debian} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /désinstaller/i }),
    );
    fireEvent.click(screen.getByRole("button", { name: /confirmer/i }));

    await waitFor(() =>
      expect(screen.getByText(/paquet système essentiel/i)).toBeTruthy(),
    );
    // Le catalogue reste là : un échec ne fait pas disparaître le reste.
    expect(screen.getByText("MailFlow")).toBeTruthy();
  });

  it("signale une référence de dépôt invalide sans vider le champ", async () => {
    addRepo.mockRejectedValue({
      code: "invalid_repo",
      detail: "n'importe quoi",
    });

    render(<Harness environment={debian} />);
    await screen.findByText("MailFlow");

    fireEvent.click(screen.getByRole("button", { name: /ajouter un dépôt/i }));
    const field = screen.getByLabelText(/ajouter un dépôt github/i);
    fireEvent.change(field, { target: { value: "n'importe quoi" } });
    fireEvent.click(screen.getByRole("button", { name: /^ajouter$/i }));

    await waitFor(() =>
      expect(screen.getByText(/dépôt github non reconnu/i)).toBeTruthy(),
    );
    expect((field as HTMLInputElement).value).toBe("n'importe quoi");
  });

  it("ajoute un dépôt et recharge la liste", async () => {
    addRepo.mockResolvedValue(undefined);

    render(<Harness environment={debian} />);
    await screen.findByText("MailFlow");

    fireEvent.click(screen.getByRole("button", { name: /ajouter un dépôt/i }));
    fireEvent.change(screen.getByLabelText(/ajouter un dépôt github/i), {
      target: { value: "microsoft/vscode" },
    });
    fireEvent.click(screen.getByRole("button", { name: /^ajouter$/i }));

    await waitFor(() =>
      expect(addRepo).toHaveBeenCalledWith("microsoft/vscode"),
    );
    await waitFor(() => expect(listRepos).toHaveBeenCalledTimes(2));
  });

  it("referme la fenêtre d'ajout une fois le dépôt accepté", async () => {
    addRepo.mockResolvedValue("microsoft/vscode");

    render(<Harness environment={debian} />);
    await screen.findByText("MailFlow");

    fireEvent.click(screen.getByRole("button", { name: /ajouter un dépôt/i }));
    fireEvent.change(screen.getByLabelText(/ajouter un dépôt github/i), {
      target: { value: "microsoft/vscode" },
    });
    fireEvent.click(screen.getByRole("button", { name: /^ajouter$/i }));

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("filtre le catalogue selon la recherche", async () => {
    listRepos.mockResolvedValue([
      row,
      { ...row, slug: "TISEPSE/Nexus", label: "Nexus" },
    ]);

    render(<Harness environment={debian} />);
    await screen.findByText("Nexus");

    const search = screen.getByRole("searchbox", {
      name: /chercher un dépôt/i,
    });
    fireEvent.change(search, { target: { value: "nex" } });
    expect(screen.queryByText("MailFlow")).toBeNull();
    expect(screen.getByText("Nexus")).toBeTruthy();

    fireEvent.change(search, { target: { value: "introuvable" } });
    expect(screen.getByText(/rien dans le catalogue/i)).toBeTruthy();

    // Une seule lettre ne part pas sur GitHub : le catalogue seul répond.
    fireEvent.change(search, { target: { value: "z" } });
    expect(screen.getByText(/aucun dépôt ne correspond/i)).toBeTruthy();
  });

  describe("chercher sur GitHub", () => {
    const proton = {
      ...fresh,
      slug: "ProtonMail/WebClients",
      owner: "ProtonMail",
      repo: "WebClients",
      label: "WebClients",
      description: null,
      bundled: false,
    };
    const hit = {
      slug: "ProtonMail/WebClients",
      description: "Monorepo hosting the proton web clients",
      stars: 4321,
    };

    /** Tape dans la barre de recherche, une fois le catalogue affiché. */
    async function search(text: string) {
      await screen.findByRole("searchbox", { name: /chercher un dépôt/i });
      await waitFor(() => expect(listRepos).toHaveBeenCalled());
      fireEvent.change(
        screen.getByRole("searchbox", { name: /chercher un dépôt/i }),
        { target: { value: text } },
      );
    }

    it("n'interroge pas GitHub quand le catalogue répond", async () => {
      render(<Harness environment={debian} />);
      await search("mail");

      await new Promise((resolve) => setTimeout(resolve, 800));
      expect(searchGithub).not.toHaveBeenCalled();
    });

    it("cherche sur GitHub quand rien du catalogue ne correspond", async () => {
      searchGithub.mockResolvedValue([hit]);

      render(<Harness environment={debian} />);
      await search("proton");

      const results = await screen.findByRole(
        "region",
        { name: /sur github/i },
        { timeout: 2000 },
      );
      expect(
        await within(results).findByText("ProtonMail/WebClients"),
      ).toBeTruthy();
      expect(
        within(results).getByText("Monorepo hosting the proton web clients"),
      ).toBeTruthy();
      expect(searchGithub).toHaveBeenCalledTimes(1);
      expect(searchGithub).toHaveBeenCalledWith("proton");
    });

    it("attend une pause avant d'interroger GitHub", async () => {
      render(<Harness environment={debian} />);
      await search("pro");
      await search("prot");
      await search("proton");

      await waitFor(() => expect(searchGithub).toHaveBeenCalled(), {
        timeout: 2000,
      });
      expect(searchGithub).toHaveBeenCalledTimes(1);
      expect(searchGithub).toHaveBeenCalledWith("proton");
    });

    it("dit quand GitHub refuse la recherche", async () => {
      searchGithub.mockRejectedValue({ code: "github_rate_limited" });

      render(<Harness environment={debian} />);
      await search("proton");

      const results = await screen.findByRole(
        "region",
        { name: /sur github/i },
        { timeout: 2000 },
      );
      expect(await within(results).findByText(/limite/i)).toBeTruthy();
    });

    it("ajoute un résultat au catalogue sans l'installer", async () => {
      searchGithub.mockResolvedValue([hit]);
      listRepos.mockResolvedValueOnce([row]).mockResolvedValue([row, proton]);
      addRepo.mockResolvedValue("ProtonMail/WebClients");

      render(<Harness environment={debian} />);
      await search("proton");
      fireEvent.click(
        await screen.findByRole(
          "button",
          { name: /ajouter ProtonMail\/WebClients/i },
          { timeout: 2000 },
        ),
      );

      await waitFor(() =>
        expect(addRepo).toHaveBeenCalledWith("ProtonMail/WebClients"),
      );
      // La recherche se resserre sur le dépôt ajouté : sa carte est là.
      expect(await screen.findByText("WebClients")).toBeTruthy();
      expect(prepareFromRepo).not.toHaveBeenCalled();
    });

    it("installe un résultat dans la foulée", async () => {
      searchGithub.mockResolvedValue([hit]);
      listRepos.mockResolvedValueOnce([row]).mockResolvedValue([row, proton]);
      addRepo.mockResolvedValue("ProtonMail/WebClients");
      refreshRepo.mockImplementation(async (slug: string) =>
        slug === "ProtonMail/WebClients"
          ? { ...rel, slug, updateAvailable: false }
          : rel,
      );
      prepareFromRepo.mockResolvedValue(info);
      installDeb.mockResolvedValue({
        package: "proton",
        version: "1.0.0",
        launchable: true,
      });

      render(<Harness environment={debian} />);
      await search("proton");
      fireEvent.click(
        await screen.findByRole(
          "button",
          { name: /installer ProtonMail\/WebClients/i },
          { timeout: 2000 },
        ),
      );

      await waitFor(() =>
        expect(prepareFromRepo).toHaveBeenCalledWith(
          "ProtonMail/WebClients",
          null,
        ),
      );
      expect(addRepo).toHaveBeenCalledWith("ProtonMail/WebClients");
    });
  });

  describe("installer en collant une URL", () => {
    const vscode = {
      ...fresh,
      slug: "microsoft/vscode",
      owner: "microsoft",
      repo: "vscode",
      label: "vscode",
      description: null,
      bundled: false,
    };

    /** Le catalogue avant l'ajout, puis après. */
    function catalogGains(added: typeof vscode) {
      listRepos.mockResolvedValueOnce([row]).mockResolvedValue([row, added]);
    }

    /** Colle l'URL et appuie sur le bouton « Installer » du formulaire. */
    async function pasteAndInstall(input: string) {
      await screen.findByText("MailFlow");
      fireEvent.click(
        screen.getByRole("button", { name: /ajouter un dépôt/i }),
      );
      fireEvent.change(screen.getByLabelText(/ajouter un dépôt github/i), {
        target: { value: input },
      });
      const dialog = screen.getByRole("dialog", { name: /ajouter un dépôt/i });
      fireEvent.click(
        within(dialog).getByRole("button", { name: /^installer$/i }),
      );
    }

    it("ajoute le dépôt et l'installe dans la foulée", async () => {
      catalogGains(vscode);
      addRepo.mockResolvedValue("microsoft/vscode");
      refreshRepo.mockImplementation(async (slug: string) =>
        slug === "microsoft/vscode"
          ? { ...rel, slug, tag: "1.104.2", updateAvailable: false }
          : rel,
      );
      prepareFromRepo.mockResolvedValue({
        ...info,
        sourcePath: "/cache/code.deb",
      });
      installDeb.mockResolvedValue({
        package: "code",
        version: "1.104.2",
        launchable: true,
      });

      render(<Harness environment={debian} />);
      await pasteAndInstall("https://github.com/microsoft/vscode");

      await waitFor(() =>
        expect(installDeb).toHaveBeenCalledWith("/cache/code.deb"),
      );
      expect(addRepo).toHaveBeenCalledWith(
        "https://github.com/microsoft/vscode",
      );
      // Un seul fichier convient : personne n'a eu à le désigner.
      expect(prepareFromRepo).toHaveBeenCalledWith("microsoft/vscode", null);
    });

    it("ouvre le choix du fichier au lieu de deviner quand plusieurs conviennent", async () => {
      catalogGains(vscode);
      addRepo.mockResolvedValue("microsoft/vscode");
      refreshRepo.mockImplementation(async (slug: string) =>
        slug === "microsoft/vscode"
          ? {
              ...rel,
              slug,
              updateAvailable: false,
              assets: [
                {
                  name: "code_amd64.deb",
                  url: "https://github.com/a",
                  size: 1,
                },
                {
                  name: "code_arm64.deb",
                  url: "https://github.com/b",
                  size: 1,
                },
              ],
            }
          : rel,
      );

      render(<Harness environment={debian} />);
      await pasteAndInstall("microsoft/vscode");

      // Les fichiers s'offrent sans un clic de plus sur « Choisir… ».
      expect(
        await screen.findByRole("button", { name: "code_arm64.deb" }),
      ).toBeTruthy();
      expect(prepareFromRepo).not.toHaveBeenCalled();
    });

    it("dit pourquoi rien ne s'installe quand le dépôt n'a pas de release", async () => {
      catalogGains(vscode);
      addRepo.mockResolvedValue("microsoft/vscode");
      refreshRepo.mockImplementation((slug: string) =>
        slug === "microsoft/vscode"
          ? Promise.reject({ code: "no_release", detail: "microsoft/vscode" })
          : Promise.resolve(rel),
      );

      const { container } = render(<Harness environment={debian} />);
      await pasteAndInstall("microsoft/vscode");

      // Le message tient sous le champ, là où le geste a été fait.
      await waitFor(() =>
        expect(container.querySelector(".result--error")?.textContent).toMatch(
          /microsoft\/vscode n'a publié aucune release/,
        ),
      );
      expect(prepareFromRepo).not.toHaveBeenCalled();
    });

    it("ne réinstalle pas un dépôt déjà à jour", async () => {
      listRepos.mockResolvedValue([row]);
      addRepo.mockResolvedValue("TISEPSE/MailFlow");
      refreshRepo.mockResolvedValue({ ...rel, updateAvailable: false });

      render(<Harness environment={debian} />);
      await pasteAndInstall("TISEPSE/MailFlow");

      await waitFor(() => expect(listRepos).toHaveBeenCalledTimes(2));
      await waitFor(() =>
        expect(screen.getByText(/à jour \(0\.1\.8\)/i)).toBeTruthy(),
      );
      expect(prepareFromRepo).not.toHaveBeenCalled();
    });
  });

  it("force la vérification quand on la demande", async () => {
    render(<Harness environment={debian} />);
    await screen.findByText("MailFlow");

    fireEvent.click(
      screen.getByRole("button", { name: /vérifier maintenant/i }),
    );

    await waitFor(() =>
      expect(refreshRepo).toHaveBeenCalledWith("TISEPSE/MailFlow", true),
    );
  });

  it("garde le téléchargement en cours quand on change d'onglet", async () => {
    // Le backend, lui, n'a jamais rien annulé : c'est l'interface qui oubliait.
    let finish: (info: unknown) => void = () => {};
    prepareFromRepo.mockImplementation(
      () => new Promise((resolve) => (finish = resolve)),
    );

    installDeb.mockResolvedValue({
      package: "mail-flow",
      version: "0.1.9",
      launchable: true,
    });

    const { rerender } = render(<Harness environment={debian} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /mettre à jour/i }),
    );
    await waitFor(() => expect(screen.getByRole("progressbar")).toBeTruthy());

    // Passage sur un autre onglet, puis retour.
    rerender(<Harness environment={debian} showRepos={false} />);
    rerender(<Harness environment={debian} />);

    // La vue relit son catalogue, mais le téléchargement, lui, n'a rien perdu :
    // il réapparaît sur sa ligne, à l'avancement où il en était.
    await waitFor(() => expect(screen.getByRole("progressbar")).toBeTruthy());
    expect(prepareFromRepo).toHaveBeenCalledTimes(1);

    // Et il aboutit normalement.
    finish(info);
    await waitFor(() => expect(installDeb).toHaveBeenCalled());
  });

  it("garde le catalogue sous les yeux pendant une opération", async () => {
    prepareFromRepo.mockImplementation(() => new Promise(() => {}));

    render(<Harness environment={debian} />);
    fireEvent.click(
      await screen.findByRole("button", { name: /mettre à jour/i }),
    );

    await waitFor(() => expect(screen.getByRole("progressbar")).toBeTruthy());
    // Le catalogue reste là : une opération ne fait pas disparaître le reste.
    expect(screen.getByText("MailFlow")).toBeTruthy();
    expect(
      screen.getByRole("button", { name: /ajouter un dépôt/i }),
    ).toBeTruthy();
  });

  it("empile un second dépôt pendant que le premier s'installe", async () => {
    listRepos.mockResolvedValue([
      row,
      { ...row, slug: "TISEPSE/Nexus", label: "Nexus" },
    ]);
    prepareFromRepo.mockResolvedValue(info);

    let finishFirst: () => void = () => {};
    installDeb
      .mockImplementationOnce(
        () => new Promise((resolve) => (finishFirst = () => resolve({}))),
      )
      .mockResolvedValue({});

    render(<Harness environment={debian} />);
    const actions = await screen.findAllByRole("button", {
      name: /mettre à jour/i,
    });
    fireEvent.click(actions[0]);
    fireEvent.click(actions[1]);

    // Le second n'attend pas un clic de plus : il prend sa place dans la file.
    await waitFor(() => expect(prepareFromRepo).toHaveBeenCalledTimes(2));
    expect(installDeb).toHaveBeenCalledTimes(1);

    finishFirst();
    await waitFor(() => expect(installDeb).toHaveBeenCalledTimes(2));
  });

  it("laisse la file avancer quand une ligne échoue", async () => {
    listRepos.mockResolvedValue([
      row,
      { ...row, slug: "TISEPSE/Nexus", label: "Nexus" },
    ]);
    prepareFromRepo.mockImplementation((slug: string) =>
      slug === "TISEPSE/Nexus"
        ? Promise.resolve(info)
        : Promise.reject({ code: "offline", detail: "résolution du nom" }),
    );
    installDeb.mockResolvedValue({});

    render(<Harness environment={debian} />);
    const actions = await screen.findAllByRole("button", {
      name: /mettre à jour/i,
    });
    fireEvent.click(actions[0]);
    fireEvent.click(actions[1]);

    // Le voisin s'installe malgré l'échec, qui reste affiché sur sa ligne.
    await waitFor(() => expect(installDeb).toHaveBeenCalledTimes(1));
    expect(screen.getByText(/github est injoignable/i)).toBeTruthy();
    expect(screen.getByRole("button", { name: /réessayer/i })).toBeTruthy();
  });

  it("sort de la file une ligne qui n'a pas encore commencé", async () => {
    listRepos.mockResolvedValue([
      row,
      { ...row, slug: "TISEPSE/Nexus", label: "Nexus" },
    ]);
    prepareFromRepo.mockImplementation(() => new Promise(() => {}));

    render(<Harness environment={debian} />);
    const actions = await screen.findAllByRole("button", {
      name: /mettre à jour/i,
    });
    fireEvent.click(actions[0]);
    fireEvent.click(actions[1]);

    // Le premier télécharge, le second attend et peut encore renoncer.
    const leave = await screen.findByRole("button", {
      name: /retirer de la file/i,
    });
    fireEvent.click(leave);

    await waitFor(() =>
      expect(
        screen.queryByRole("button", { name: /retirer de la file/i }),
      ).toBeNull(),
    );
    expect(prepareFromRepo).toHaveBeenCalledTimes(1);
  });

  it("garde le formulaire sous la main pendant la lecture du catalogue", () => {
    listRepos.mockImplementation(() => new Promise(() => {}));
    render(<Harness environment={debian} />);

    // Rien à attendre pour coller une URL : seule la liste patiente.
    expect(
      screen.getByRole("button", { name: /ajouter un dépôt/i }),
    ).toBeTruthy();
    expect(
      screen.getByRole("button", { name: /vérifier maintenant/i }),
    ).toBeTruthy();
  });

  it("dessine des lignes fantômes quand le catalogue se fait attendre", async () => {
    vi.useFakeTimers();
    try {
      listRepos.mockImplementation(() => new Promise(() => {}));
      const { container } = render(<Harness environment={debian} />);

      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });
      expect(container.querySelector(".skeleton")).toBeNull();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(300);
      });
      expect(container.querySelector(".skeleton__row")).not.toBeNull();
      expect(screen.getByRole("status").textContent).toMatch(
        /lecture du catalogue/i,
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("invite à ajouter un dépôt quand le catalogue est vide", async () => {
    listRepos.mockResolvedValue([]);
    render(<Harness environment={debian} />);
    await waitFor(() =>
      expect(screen.getByText(/catalogue est vide/i)).toBeTruthy(),
    );
  });
});
