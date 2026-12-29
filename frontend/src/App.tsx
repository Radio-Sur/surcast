import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { BrowserRouter, Navigate, Route, Routes } from "react-router-dom";
import { ErrorBoundary } from "@/components/error-boundary";
import { AppLayout } from "@/components/layout/app-layout";
import { RequireAccess } from "@/components/layout/require-access";
import { AccountPage } from "@/pages/account";
import { AdminAzuracastPage } from "@/pages/admin/azuracast";
import { AdminBackupsPage } from "@/pages/admin/backups";
import { AdminHttpsPage } from "@/pages/admin/https";
import { AdminIcecastPage } from "@/pages/admin/icecast";
import { AdminLogsPage } from "@/pages/admin/logs";
import { AdminSettingsPage } from "@/pages/admin/settings";
import { AdminStereoToolPage } from "@/pages/admin/stereo-tool";
import { AdminTtsPage } from "@/pages/admin/tts";
import { AdminWebhooksPage } from "@/pages/admin/webhooks";
import { DjPage } from "@/pages/dj";
import { FilesPage } from "@/pages/files";
import { HomePage } from "@/pages/home";
import { LoginPage } from "@/pages/login";
import { PlaylistDetailPage } from "@/pages/playlists/detail";
import { PlaylistsListPage } from "@/pages/playlists/list";
import { SetupPage } from "@/pages/setup";
import { SongsPage } from "@/pages/songs";
import { StationDetailPage } from "@/pages/stations/detail";
import { StationsListPage } from "@/pages/stations/list";
import { UsersPage } from "@/pages/users";
import { AuthProvider } from "@/providers/auth-provider";
import { LiveProvider } from "@/providers/live-provider";
import { OnlineStatusProvider } from "@/providers/online-status-provider";
import { SnackbarProvider } from "@/providers/snackbar-provider";
import { ThemeProvider } from "@/providers/theme-provider";

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      retry: 1,
      staleTime: 30_000,
      refetchOnWindowFocus: false,
      gcTime: 300_000,
    },
    mutations: {
      onError(error) {
        console.error("Unhandled mutation error:", error);
      },
    },
  },
});

function Panel() {
  return (
    <AuthProvider>
      <ErrorBoundary>
        <SnackbarProvider>
          <OnlineStatusProvider>
            <LiveProvider>
              <Routes>
                <Route path="/login" element={<LoginPage />} />
                <Route path="/setup" element={<SetupPage />} />
                <Route element={<AppLayout />}>
                  <Route element={<RequireAccess />}>
                    <Route path="/" element={<HomePage />} />
                    <Route path="/stations" element={<StationsListPage />} />
                    <Route path="/stations/:id" element={<StationDetailPage />} />
                    <Route path="/songs" element={<SongsPage />} />
                    <Route path="/files" element={<FilesPage />} />
                    <Route path="/playlists" element={<PlaylistsListPage />} />
                    <Route path="/playlists/:id" element={<PlaylistDetailPage />} />
                    <Route path="/account" element={<AccountPage />} />
                    <Route path="/users" element={<UsersPage />} />
                    <Route path="/admin/icecast" element={<AdminIcecastPage />} />
                    <Route path="/admin/settings" element={<AdminSettingsPage />} />
                    <Route path="/admin/tts" element={<AdminTtsPage />} />
                    <Route path="/admin/logs" element={<AdminLogsPage />} />
                    <Route path="/admin/stereo-tool" element={<AdminStereoToolPage />} />
                    <Route path="/admin/backups" element={<AdminBackupsPage />} />
                    <Route path="/admin/azuracast" element={<AdminAzuracastPage />} />
                    <Route path="/admin/webhooks" element={<AdminWebhooksPage />} />
                    <Route path="/admin/https" element={<AdminHttpsPage />} />
                  </Route>
                </Route>
                <Route path="/api-keys" element={<Navigate to="/account" replace />} />
                <Route path="*" element={<Navigate to="/" replace />} />
              </Routes>
            </LiveProvider>
          </OnlineStatusProvider>
        </SnackbarProvider>
      </ErrorBoundary>
    </AuthProvider>
  );
}

function App() {
  return (
    <QueryClientProvider client={queryClient}>
      <BrowserRouter>
        <ThemeProvider>
          <Routes>
            {/* Has nothing to do with the accounts and the session of the panel. */}
            <Route
              path="/dj"
              element={
                <ErrorBoundary>
                  <DjPage />
                </ErrorBoundary>
              }
            />
            <Route path="*" element={<Panel />} />
          </Routes>
        </ThemeProvider>
      </BrowserRouter>
    </QueryClientProvider>
  );
}

export default App;
