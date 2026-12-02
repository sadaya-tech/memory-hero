# DiskRescue

Aplikasi Windows untuk mendiagnosis dan memulihkan hardisk yang "tidak terdeteksi": disk offline, tanpa huruf drive, partisi hilang, filesystem RAW, file terhapus, dan disk yang mulai rusak.

Disk sumber selalu dibuka **hanya-baca**. Aksi yang menulis ke disk (Quick Fix, mengembalikan partisi) selalu meminta konfirmasi dengan mengetik nama disk, dan tercatat di Log.

## Membuat installer (MSI)

Di Windows 10/11 x64:

1. Pasang [Rust](https://rustup.rs) (toolchain `stable-x86_64-pc-windows-msvc`), Visual Studio Build Tools dengan workload "Desktop development with C++", Node.js 20+, dan pnpm.
2. Jalankan:

   ```powershell
   pnpm install
   pnpm tauri build
   ```

3. Installer ada di `src-tauri\target\release\bundle\msi\DiskRescue_<versi>_x64_en-US.msi`.

WiX (pembuat MSI) diunduh otomatis oleh Tauri saat build pertama. Installer memasang WebView2 jika belum ada, dan butuh internet untuk itu (Windows 10/11 terbaru biasanya sudah punya WebView2).

Versi aplikasi diambil dari `package.json` (dipakai juga oleh installer dan status bar).

## Pengembangan

```powershell
pnpm tauri dev   # aplikasi lengkap, perlu dijalankan sebagai Administrator
pnpm dev         # UI saja di browser, memakai data contoh
pnpm test        # tes frontend
cd src-tauri; cargo test
```

## Menguji dengan aman

Jangan pernah menguji di disk sistem. Buat disk virtual untuk tiap skenario:

```text
diskpart
create vdisk file=C:\uji\kasus1.vhdx maximum=2048 type=expandable
attach vdisk
```

Lalu siapkan skenarionya: hapus partisi, rusak boot sector, offline-kan disk, atau hapus file lalu tulis sebagian. Lepas dengan `detach vdisk`.

## Lokasi file

| Apa | Di mana |
|---|---|
| Ekspor log, sesi pemindaian (`.drsession`) | `Documents\DiskRescue\` |
| Cadangan sektor sebelum tabel partisi diubah | `%APPDATA%\app.diskrescue\backup\` |
| Peta sektor rusak saat imaging | `<file image>.img.map` |
