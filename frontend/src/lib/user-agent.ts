export interface Device {
  /** Of the browser, or of a program that is none. */
  browser?: string;
  system?: string;
  mobile: boolean;
}

/** The first match counts: most browsers also claim to be Chrome or Safari. */
const BROWSERS: [RegExp, string][] = [
  [/\bEdg(e|A|iOS)?\//, "Edge"],
  [/\b(OPR|OPT|OPiOS)\//, "Opera"],
  [/\bSamsungBrowser\//, "Samsung Internet"],
  [/\bVivaldi\//, "Vivaldi"],
  [/\b(Firefox|FxiOS)\//, "Firefox"],
  [/\b(Chrome|Chromium|CriOS)\//, "Chrome"],
  [/\bVersion\/.*\bSafari\//, "Safari"],
];

/** The first match counts: iPhones mention Mac OS, Android mentions Linux. */
const SYSTEMS: [RegExp, string][] = [
  [/\biPhone\b/, "iPhone"],
  [/\biPad\b/, "iPad"],
  [/\bAndroid\b/, "Android"],
  [/\bWindows\b/, "Windows"],
  [/\bCrOS\b/, "ChromeOS"],
  [/\bMac OS X\b|\bMacintosh\b/, "macOS"],
  [/\bLinux\b/, "Linux"],
];

/** What a user agent says in words people know. Parts it does not reveal are missing. */
export function describeUserAgent(userAgent: string | null): Device {
  const text = userAgent ?? "";
  const find = (names: [RegExp, string][]) => names.find(([pattern]) => pattern.test(text))?.[1];
  // Programs just give their name, such as `curl/8.5.0`.
  const program = text.startsWith("Mozilla/") ? undefined : /^[^\s/]+/.exec(text)?.[0];
  return {
    browser: find(BROWSERS) ?? program,
    system: find(SYSTEMS),
    mobile: /\b(iPhone|iPad|Android|Mobile)\b/.test(text),
  };
}
