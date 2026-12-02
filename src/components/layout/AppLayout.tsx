import { useRef, type ReactNode } from "react";
import { NavLink, useLocation, useOutlet } from "react-router";
import { FileSearch, HardDrive, Copy, ScrollText, Settings, ShieldCheck, ShieldAlert, Loader2, type LucideIcon } from "lucide-react";
import { useApp } from "@/store/app";
import { cn } from "@/lib/utils";
import { t } from "@/lib/i18n";

const NAV: { to: string; label: [string, string]; Icon: LucideIcon; end?: boolean }[] = [
  { to: "/", label: ["Disk", "Disks"], Icon: HardDrive, end: true },
  { to: "/recovery", label: ["Recovery", "Recovery"], Icon: FileSearch },
  { to: "/imaging", label: ["Imaging", "Imaging"], Icon: Copy },
  { to: "/log", label: ["Log", "Log"], Icon: ScrollText },
  { to: "/settings", label: ["Pengaturan", "Settings"], Icon: Settings },
];

export function AppLayout() {
  const { isAdmin, runningOperation } = useApp();
  // Keep-alive: every visited page stays mounted (hidden when inactive), so a running scan,
  // its progress and its results survive switching menus.
  const outlet = useOutlet();
  const { pathname } = useLocation();
  const pages = useRef(new Map<string, ReactNode>());
  pages.current.set(pathname, outlet);
  return (
    <div className="flex h-full flex-col">
      <div className="flex min-h-0 flex-1">
        <nav aria-label={t("Navigasi utama", "Main navigation")} className="flex w-56 shrink-0 flex-col gap-1 border-r bg-sidebar p-3">
          <div className="mb-4 flex items-center gap-2 px-2 pt-1">
            <div className="grid size-8 place-items-center rounded-lg bg-primary text-primary-foreground">
              <HardDrive className="size-4" aria-hidden />
            </div>
            <span className="font-semibold tracking-tight">DiskRescue</span>
          </div>
          {NAV.map(({ to, label, Icon, end }) => (
            <NavLink
              key={to}
              to={to}
              end={end}
              className={({ isActive }) =>
                cn(
                  "flex items-center gap-3 rounded-lg px-3 py-2 text-sm text-muted-foreground transition-colors hover:bg-accent hover:text-foreground",
                  isActive && "bg-accent font-medium text-foreground",
                )
              }
            >
              <Icon className="size-4" aria-hidden />
              {t(...label)}
            </NavLink>
          ))}
        </nav>
        <main className="min-w-0 flex-1 overflow-y-auto">
          {[...pages.current].map(([path, page]) => (
            <div key={path} hidden={path !== pathname} className="h-full">
              {page}
            </div>
          ))}
        </main>
      </div>
      <footer className="flex h-8 shrink-0 items-center gap-5 border-t bg-sidebar px-4 text-xs text-muted-foreground">
        {isAdmin ? (
          <span className="flex items-center gap-1.5"><ShieldCheck className="size-3.5 text-ok" aria-hidden />Administrator</span>
        ) : (
          <span className="flex items-center gap-1.5 text-crit"><ShieldAlert className="size-3.5" aria-hidden />{t("Bukan Administrator", "Not Administrator")}</span>
        )}
        <span className="flex items-center gap-1.5">
          {runningOperation ? (
            <><Loader2 className="size-3.5 animate-spin" aria-hidden />{runningOperation}</>
          ) : (
            t("Tidak ada operasi berjalan", "No operation running")
          )}
        </span>
        <span className="ml-auto font-mono">v{__APP_VERSION__}</span>
      </footer>
    </div>
  );
}
