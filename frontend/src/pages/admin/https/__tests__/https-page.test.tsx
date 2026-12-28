import { configure } from "@testing-library/react";
import { HttpResponse, http } from "msw";
import { Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { fakeCertificate, seedWebSettings } from "@/mocks/handlers/web";
import { server } from "@/mocks/server";
import { AdminHttpsPage } from "@/pages/admin/https";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";
import type { WebSettings, WebSettingsUpdate } from "@/types/web";

configure({ asyncUtilTimeout: 5000 });

declare const jsdom: { reconfigure: (options: { url: string }) => void };

const PUBLIC = "https://radio.example.com";
const START = window.location.href;

let sent: WebSettingsUpdate[];

beforeEach(() => {
  sent = [];
  server.events.on("request:start", async ({ request }) => {
    if (request.method === "PUT" && request.url.endsWith("/api/admin/web")) sent.push(await request.clone().json());
  });
});

afterEach(() => {
  server.events.removeAllListeners();
  jsdom.reconfigure({ url: START });
});

async function open(settings: Partial<WebSettings> = {}, url = "http://radio.example.com:3001/") {
  jsdom.reconfigure({ url });
  setupAuth();
  seedWebSettings(settings);
  render(<AdminHttpsPage />);
  const section = async (name: string) => within(await screen.findByRole("region", { name }));
  return {
    user: userEvent.setup(),
    address: await section("Public address"),
    https: await section("HTTPS"),
    certificate: await section("Certificate"),
  };
}

const working = { https_enabled: true, certificate: fakeCertificate() };
const redirect = (https: { getByRole: typeof screen.getByRole }) =>
  https.getByRole("switch", { name: "Always send visitors to HTTPS" });

describe("AdminHttpsPage", () => {
  it("offers streams at the public address only when there is one", async () => {
    const { user, address } = await open({ proxy_streams: false });
    const streams = address.getByRole("switch");
    expect(streams).toBeDisabled();
    await user.type(address.getByRole("textbox"), PUBLIC);
    await user.click(streams);
    await user.click(address.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(sent).toEqual([{ public_url: PUBLIC, proxy_streams: true }]));
    await waitFor(() => expect(address.getByRole("button", { name: "Save" })).toBeDisabled());
  });

  it("shows where the panel is once HTTPS is on", async () => {
    const { user, https, certificate } = await open();
    expect(certificate.getByText("There is no certificate yet.")).toBeInTheDocument();
    await user.click(https.getByRole("switch", { name: "Turn on HTTPS on port 3443" }));
    const available = within(await https.findByText(/The panel is also available at/));
    expect(available.getByRole("link")).toHaveAttribute("href", "https://radio.example.com:3443/admin/https");
    expect(certificate.getByText(/browsers warn about this certificate/)).toBeInTheDocument();
  });

  it("does not offer the redirect before HTTPS works", async () => {
    const { https } = await open({ ...working, error: "port_unavailable", public_url: PUBLIC }, `${PUBLIC}/`);
    expect(redirect(https)).toBeDisabled();
    expect(https.getByText(/Port 3443 cannot be opened/)).toBeInTheDocument();
    expect(https.getByText("Available once HTTPS works.")).toBeInTheDocument();
  });

  it.each([
    ["over HTTP", { ...working }, "http://radio.example.com:3001/", "https://radio.example.com:3443"],
    // Port 443 is forwarded; 3443 may be closed.
    ["on another port", { ...working }, `${PUBLIC}/`, "https://radio.example.com:3443"],
    ["at another address", { ...working, public_url: PUBLIC }, "https://10.0.0.2:3443/", PUBLIC],
  ])("sends an administrator %s to the target of the redirect first", async (_, settings, url, target) => {
    const { https } = await open(settings, url);
    expect(redirect(https)).toBeDisabled();
    const help = https.getByText(/do not lock yourself out/);
    expect(within(help).getByRole("link", { name: target })).toHaveAttribute("href", `${target}/admin/https`);
  });

  it.each([
    ["its own HTTPS", { ...working }, "https://radio.example.com:3443/"],
    ["a server in front of it", { public_url: PUBLIC }, `${PUBLIC}/`],
  ])("turns the redirect on for somebody who is there already through %s", async (_, settings, url) => {
    const { user, https } = await open(settings, url);
    await user.click(redirect(https));
    await waitFor(() => expect(redirect(https)).toBeChecked());
    expect(sent).toEqual([{ redirect_to_https: true }]);
  });

  it("can always turn the redirect off", async () => {
    const { user, https } = await open({ ...working, redirect_to_https: true, public_url: PUBLIC });
    await user.click(redirect(https));
    await waitFor(() => expect(redirect(https)).not.toBeChecked());
  });

  it("says that a new address ended the redirect", async () => {
    const { user, address, https } = await open({ ...working, redirect_to_https: true });
    await user.type(address.getByRole("textbox"), PUBLIC);
    await user.click(address.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(/The redirect to HTTPS was turned off/)).toBeInTheDocument();
    expect(redirect(https)).not.toBeChecked();
  });

  it("asks before cutting off the connection in use", async () => {
    const { user, https } = await open(working, "https://radio.example.com:3443/");
    const enabled = https.getByRole("switch", { name: /Turn on HTTPS/ });
    await user.click(enabled);
    await user.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(sent).toEqual([]);
    await user.click(enabled);
    await user.click(await screen.findByRole("button", { name: "Turn off" }));
    await waitFor(() => expect(sent).toEqual([{ https_enabled: false }]));
  });

  it("creates a certificate for every address that was entered", async () => {
    const { user, certificate } = await open({ public_url: "https://public.example.com" });
    const names = certificate.getByRole("textbox", { name: "Names and IP addresses" });
    expect(names).toHaveValue("public.example.com\nradio.example.com\nlocalhost");
    await user.clear(names);
    await user.type(names, "one.test, 10.0.0.7");
    await user.click(certificate.getByRole("button", { name: "Create certificate" }));
    expect(await certificate.findByText("one.test, 10.0.0.7", { selector: "dd" })).toBeInTheDocument();
    expect(certificate.getByText("This server (self-signed)")).toBeInTheDocument();
  });

  it("takes a certificate from a file and forgets the key afterwards", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const { user, certificate } = await open();
    await user.click(certificate.getByRole("radio", { name: "Uploaded here" }));
    const pem = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
    await user.upload(certificate.getByLabelText("File: Certificate (PEM)"), new File([pem], "fullchain.pem"));
    const field = certificate.getByRole("textbox", { name: "Certificate (PEM)" });
    await waitFor(() => expect(field).toHaveValue(pem));

    const key = certificate.getByRole("textbox", { name: "Private key (PEM)" });
    await user.type(key, "wrong");
    await user.click(certificate.getByRole("button", { name: "Use this certificate" }));
    expect(await certificate.findByText(/This is not a usable private key/)).toBeInTheDocument();
    expect(field).toHaveValue(pem);

    await user.clear(key);
    await user.type(key, "-----BEGIN PRIVATE KEY-----");
    await user.click(certificate.getByRole("button", { name: "Use this certificate" }));
    expect(await certificate.findByText("Test Authority")).toBeInTheDocument();
    expect(certificate.getByRole("textbox", { name: "Private key (PEM)" })).toHaveValue("");
    expect(certificate.queryByText(/This is not a usable private key/)).not.toBeInTheDocument();
  });

  it("switches to files on the server", async () => {
    const { user, certificate } = await open();
    await user.click(certificate.getByRole("radio", { name: /Files on the server/ }));
    await user.type(certificate.getByRole("textbox", { name: /Path to the certificate/ }), "/certs/a.pem");
    await user.type(certificate.getByRole("textbox", { name: /Path to the private key/ }), "/certs/a.key");
    await user.click(certificate.getByRole("button", { name: "Use these files" }));
    await waitFor(() =>
      expect(sent).toEqual([
        { certificate_source: "files", certificate_path: "/certs/a.pem", private_key_path: "/certs/a.key" },
      ]),
    );
  });

  it("tells a broken renewal from the certificate still in use", async () => {
    const soon = new Date(Date.now() + 5.5 * 24 * 60 * 60 * 1000).toISOString();
    const { certificate } = await open({
      ...working,
      certificate_source: "files",
      certificate: fakeCertificate({ not_after: soon }),
      error: "key_mismatch",
    });
    const alerts = certificate.getAllByRole("alert").map((alert) => alert.textContent);
    expect(alerts).toEqual([
      expect.stringMatching(/private key does not belong.*last working certificate stays in use/),
      expect.stringContaining("expires in 5 days"),
    ]);
  });

  it("sends accounts without system.settings home without asking for the settings", async () => {
    const requested = vi.fn();
    setupAuth({
      role: "user",
      permissions: {
        all: false,
        global: ["library.view"],
        every_station: [],
        stations: {},
        every_playlist: [],
        playlists: {},
      },
    });
    server.use(
      http.get("/api/admin/web", () => {
        requested();
        return new HttpResponse(null, { status: 403 });
      }),
    );
    render(
      <Routes>
        <Route path="/" element={<p>Home</p>} />
        <Route path="/admin/https" element={<AdminHttpsPage />} />
      </Routes>,
      { route: "/admin/https" },
    );
    expect(await screen.findByText("Home")).toBeInTheDocument();
    expect(requested).not.toHaveBeenCalled();
  });
});
