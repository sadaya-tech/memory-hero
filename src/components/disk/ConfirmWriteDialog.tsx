import { useState } from "react";
import { AlertTriangle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import type { Disk } from "@/lib/types";
import { t } from "@/lib/i18n";

/** Gate for any action that writes to a disk: user must type the exact disk name. */
export function ConfirmWriteDialog({
  disk, actionLabel, impact, open, onOpenChange, onConfirm,
}: {
  disk: Disk;
  actionLabel: string;
  impact: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => void;
}) {
  const [typed, setTyped] = useState("");
  const expected = `Disk ${disk.number}`;
  const matches = typed.trim().toLowerCase() === expected.toLowerCase();

  return (
    <Dialog open={open} onOpenChange={(o) => { setTyped(""); onOpenChange(o); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <AlertTriangle className="size-5 text-warn" aria-hidden />
            {actionLabel}
          </DialogTitle>
          <DialogDescription>
            {t("Aksi ini akan menulis ke", "This action writes to")} <strong className="text-foreground">{expected}</strong> ({disk.model}).
          </DialogDescription>
        </DialogHeader>
        <p className="rounded-lg bg-muted p-3 text-sm">{impact}</p>
        <label className="grid gap-2 text-sm">
          <span>
            {t("Ketik", "Type")} <span className="font-mono font-semibold">{expected}</span> {t("untuk konfirmasi:", "to confirm:")}
          </span>
          <Input value={typed} onChange={(e) => setTyped(e.target.value)} autoComplete="off" spellCheck={false} />
        </label>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>{t("Batal", "Cancel")}</Button>
          <Button disabled={!matches} onClick={() => { setTyped(""); onConfirm(); }}>
            {actionLabel}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
