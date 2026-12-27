import { describe, expect, it } from "vitest";
import { describeUserAgent } from "@/lib/user-agent";

const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
const WEBKIT = "AppleWebKit/537.36 (KHTML, like Gecko)";

describe("describeUserAgent", () => {
  it.each([
    [`${WINDOWS} ${WEBKIT} Chrome/140.0.0.0 Safari/537.36`, "Chrome", "Windows", false],
    [`${WINDOWS} ${WEBKIT} Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0`, "Edge", "Windows", false],
    [`${WINDOWS} ${WEBKIT} Chrome/139.0.0.0 Safari/537.36 OPR/124.0.0.0`, "Opera", "Windows", false],
    ["Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0", "Firefox", "Linux", false],
    [`Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) ${WEBKIT} Chrome/140.0.0.0 Safari/537.36`, "Chrome", "ChromeOS", false],
    [
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Safari/605.1.15",
      "Safari",
      "macOS",
      false,
    ],
    [
      "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/140.0 Mobile/15E148 Safari/604.1",
      "Chrome",
      "iPhone",
      true,
    ],
    [
      `Mozilla/5.0 (Linux; Android 10; K) ${WEBKIT} SamsungBrowser/28.0 Chrome/130.0.0.0 Mobile Safari/537.36`,
      "Samsung Internet",
      "Android",
      true,
    ],
  ])("recognises %s", (userAgent, browser, system, mobile) => {
    expect(describeUserAgent(userAgent)).toEqual({ browser, system, mobile });
  });

  it("names programs and admits what it does not know", () => {
    expect(describeUserAgent("curl/8.5.0")).toEqual({ browser: "curl", system: undefined, mobile: false });
    for (const unknown of [null, "", "Mozilla/5.0"]) {
      expect(describeUserAgent(unknown)).toEqual({ browser: undefined, system: undefined, mobile: false });
    }
  });
});
