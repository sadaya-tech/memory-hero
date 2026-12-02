import { isTauri } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderOpen } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { t } from "@/lib/i18n";

/** Folder path: typed, or picked with the Windows folder dialog. */
export function FolderInput({ id, value, onChange, placeholder, label, invalid, disabled }: {
  id?: string;
  value: string;
  onChange: (path: string) => void;
  placeholder: string;
  label: string;
  invalid?: boolean;
  disabled?: boolean;
}) {
  async function pick() {
    const dir = await open({ directory: true, title: label, defaultPath: value.trim() || undefined });
    if (typeof dir === "string") onChange(dir);
  }
  return (
    <div className="flex gap-2">
      <Input id={id} placeholder={placeholder} aria-label={id ? undefined : label} aria-invalid={invalid} value={value} disabled={disabled}
        onChange={(e) => onChange(e.target.value)} />
      <Button type="button" variant="outline" onClick={() => void pick()} disabled={disabled || !isTauri()}>
        <FolderOpen aria-hidden />
        {t("Pilih…", "Browse…")}
      </Button>
    </div>
  );
}
