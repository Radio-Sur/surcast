import { Outlet, useLocation } from "react-router-dom";
import { usePermissions } from "@/hooks/use-permissions";
import { NoAccess } from "./no-access";
import { canOpen } from "./pages";

/** Layout route around all pages. The backend checks every request itself; this only explains the refusal. */
export function RequireAccess() {
  const access = usePermissions();
  const { pathname } = useLocation();
  return canOpen(pathname, access) ? <Outlet /> : <NoAccess />;
}
