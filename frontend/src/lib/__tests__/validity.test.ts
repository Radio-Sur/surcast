import { expect, it } from "vitest";
import { validityState } from "@/lib/validity";

it("includes the first and the last day, also across a leap day and a new year", () => {
  const dates = { valid_from: "2027-12-31", valid_until: "2028-02-29" };
  const states = ["2027-12-30", "2027-12-31", "2028-01-01", "2028-02-29", "2028-03-01"].map((date) =>
    validityState(dates, date),
  );
  expect(states).toEqual(["upcoming", "valid", "valid", "valid", "expired"]);
});

it("has no limit where a date is missing", () => {
  expect(validityState({ valid_from: null, valid_until: null }, "2026-01-01")).toBe("valid");
  expect(validityState({ valid_from: null, valid_until: "2026-01-01" }, "1999-01-01")).toBe("valid");
  expect(validityState({ valid_from: "2026-01-01", valid_until: null }, "2099-01-01")).toBe("valid");
});
