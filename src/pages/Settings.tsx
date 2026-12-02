import { Languages, Moon, Sun } from "lucide-react";
import { Button } from "@/components/ui/button";
import { t } from "@/lib/i18n";
import { useApp } from "@/store/app";
import { PageHeader } from "./PageHeader";

export function Settings() {
  const { theme, setTheme, lang, setLang, runningOperation } = useApp();
  return (
    <div className="mx-auto flex max-w-6xl flex-col gap-6 p-8">
      <PageHeader title={t("Pengaturan", "Settings")} />
      <section className="flex items-center justify-between rounded-xl border bg-card p-5">
        <div>
          <h2 className="font-medium">{t("Tema", "Theme")}</h2>
          <p className="text-sm text-muted-foreground">{t("Mode gelap atau terang.", "Dark or light mode.")}</p>
        </div>
        <div className="flex gap-2" role="group" aria-label={t("Tema", "Theme")}>
          <Button variant={theme === "dark" ? "default" : "outline"} aria-pressed={theme === "dark"} onClick={() => setTheme("dark")}>
            <Moon aria-hidden />{t("Gelap", "Dark")}
          </Button>
          <Button variant={theme === "light" ? "default" : "outline"} aria-pressed={theme === "light"} onClick={() => setTheme("light")}>
            <Sun aria-hidden />{t("Terang", "Light")}
          </Button>
        </div>
      </section>
      <section className="flex items-center justify-between gap-4 rounded-xl border bg-card p-5">
        <div>
          <h2 className="font-medium">{t("Bahasa", "Language")}</h2>
          <p className="text-sm text-muted-foreground">
            {runningOperation
              ? t("Tunggu operasi yang sedang berjalan selesai untuk mengganti bahasa.", "Wait for the running operation to finish before changing the language.")
              : t("Bahasa tampilan, penjelasan diagnosis, dan pesan error.", "Language of the interface, diagnosis explanations and error messages.")}
          </p>
        </div>
        {/* Language names stay in their own language so either can be found. */}
        <div className="flex gap-2" role="group" aria-label={t("Bahasa", "Language")}>
          {(["id", "en"] as const).map((l) => (
            <Button key={l} variant={lang === l ? "default" : "outline"} aria-pressed={lang === l} disabled={!!runningOperation} onClick={() => void setLang(l)}>
              <Languages aria-hidden />{l === "id" ? "Bahasa Indonesia" : "English"}
            </Button>
          ))}
        </div>
      </section>
    </div>
  );
}
