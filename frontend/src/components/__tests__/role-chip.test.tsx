import { expect, it } from "vitest";
import { RoleChip } from "@/components/role-chip";
import { render, screen } from "@/test/test-utils";

it.each([
  ["admin", "Admin"],
  ["user", "User"],
  ["demo", "Demo"],
] as const)("names the account type %s", (role, label) => {
  render(<RoleChip role={role} />);
  expect(screen.getByText(label)).toBeInTheDocument();
});
