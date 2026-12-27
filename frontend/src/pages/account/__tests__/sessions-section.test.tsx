import { HttpResponse, http } from "msw";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { fakeSession } from "@/mocks/accounts";
import { seedSessions } from "@/mocks/handlers/auth";
import { server } from "@/mocks/server";
import { SessionsSection } from "@/pages/account/sessions-section";
import { render, screen, setupAuth, userEvent, waitFor, within } from "@/test/test-utils";

const PHONE = fakeSession({
  id: "phone",
  user_agent:
    "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36",
  address: "203.0.113.7",
  last_used_at: new Date(Date.now() - 2 * 3600_000 - 60_000).toISOString(),
  current: false,
});

beforeEach(() => {
  setupAuth();
  seedSessions(PHONE, fakeSession());
});

async function openList() {
  render(<SessionsSection />);
  const list = await screen.findByRole("list", { name: "Signed-in devices" }, { timeout: 5000 });
  return { user: userEvent.setup({ delay: null }), list: within(list) };
}

describe("Sessions", () => {
  it("shows each device in words and marks this one", async () => {
    const { list } = await openList();
    const [phone, current] = list.getAllByRole("listitem");
    expect(phone).toHaveTextContent("Chrome on Android");
    expect(phone).toHaveTextContent("203.0.113.7 · Last used: 2 hours ago");
    expect(phone).not.toHaveTextContent("This device");
    expect(current).toHaveTextContent("Firefox on Linux");
    expect(current).toHaveTextContent("This device");
    expect(screen.getByText(/ends its session within seconds/i)).toBeVisible();
  });

  it("signs out another device and stays signed in", async () => {
    const { user, list } = await openList();
    await user.click(list.getByRole("button", { name: "Sign out Chrome on Android" }));
    expect(await screen.findByText("Signed out: Chrome on Android")).toBeInTheDocument();
    await waitFor(() => expect(list.getAllByRole("listitem")).toHaveLength(1));
    expect(localStorage.getItem("access_token")).toBe("mock-token");
  });

  it("drops a device from the list that had signed out in the meantime", async () => {
    const { user, list } = await openList();
    seedSessions(fakeSession());
    await user.click(list.getByRole("button", { name: "Sign out Chrome on Android" }));
    await waitFor(() => expect(list.getAllByRole("listitem")).toHaveLength(1));
  });

  it("signs out here like the menu does", async () => {
    const signedOut = vi.fn();
    server.use(
      http.post("/api/auth/sign-out", ({ request }) => {
        signedOut(request.headers.get("Authorization"));
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const { user, list } = await openList();
    await user.click(list.getByRole("button", { name: "Sign out Firefox on Linux" }));
    await waitFor(() => expect(localStorage.getItem("access_token")).toBeNull());
    await waitFor(() => expect(signedOut).toHaveBeenCalledWith("Bearer mock-token"));
  });
});
