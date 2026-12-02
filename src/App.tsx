import { HashRouter, Route, Routes } from "react-router";
import { TooltipProvider } from "@/components/ui/tooltip";
import { AppLayout } from "@/components/layout/AppLayout";
import { DiskOverview } from "@/pages/DiskOverview";
import { DiskDetail } from "@/pages/DiskDetail";
import { Imaging } from "@/pages/Imaging";
import { Log } from "@/pages/Log";
import { Recovery } from "@/pages/Recovery";
import { Settings } from "@/pages/Settings";
import { useApp } from "@/store/app";

// HashRouter: Tauri serves static files, so there is no server to rewrite deep links.
export default function App() {
  // Remount on language change so every t() call is evaluated again.
  const lang = useApp((s) => s.lang);
  return (
    <TooltipProvider delayDuration={300}>
      <HashRouter key={lang}>
        <Routes>
          <Route element={<AppLayout />}>
            <Route index element={<DiskOverview />} />
            <Route path="disk/:id" element={<DiskDetail />} />
            <Route path="recovery" element={<Recovery />} />
            <Route path="imaging" element={<Imaging />} />
            <Route path="log" element={<Log />} />
            <Route path="settings" element={<Settings />} />
          </Route>
        </Routes>
      </HashRouter>
    </TooltipProvider>
  );
}
