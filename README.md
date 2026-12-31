# NFPRouter untuk Windows

**Author: ADHYNFP**

Router AI lokal: satu endpoint `127.0.0.1:20128` untuk Claude Code,
OpenCode, Hermes Agent, Antigravity IDE, Claude Desktop, Codex CLI,
Continue, dan Aider — dengan fallback antar-provider, Token Saver,
dan menu **Inject ke Agent** (backup otomatis + pratinjau + konfirmasi).

> **Status:** persiapan rilis publik. EXE saat ini **belum
> ditandatangani** (code signing); penandatanganan lewat SignPath
> Foundation sedang dipersiapkan dan menunggu persetujuan
> SignPath. Sampai itu aktif, Windows SmartScreen mungkin
> menampilkan peringatan saat pertama dijalankan (lihat di bawah).
> Repo publik: https://github.com/cpm-maintenance/nfprouter;
> halaman unduhan: https://github.com/cpm-maintenance/nfprouter/releases.

## English summary

NFPRouter is a local AI router for Windows by ADHYNFP. It exposes one
loopback-only endpoint (`127.0.0.1:20128`) that coding agents
(Claude Code, OpenCode, Codex CLI, Continue, Aider, and others) can
use with model `auto`, routing requests to AI providers the user
configures, with provider fallback and an optional Token Saver.
"Inject ke Agent" writes the local endpoint into an agent's config
file only after showing a preview and creating an automatic backup;
disconnecting restores the original file. Prompts and provider API
keys go only to the provider the user chose; all configuration is
stored locally. See the Indonesian text below for full details,
privacy, and uninstall instructions.

## Fitur

- Satu endpoint lokal untuk banyak agent (OpenAI-compatible,
  Anthropic, dan Responses API), model `auto`.
- Fallback antar-provider yang dikonfigurasi sendiri oleh pengguna.
- **Inject ke Agent**: Hubungkan/Putuskan konfigurasi agent dengan
  pratinjau perubahan, backup otomatis, dan konfirmasi — tidak ada
  perubahan konfigurasi tanpa persetujuan pengguna.
- Token Saver (Mati / Aman / Agresif / Kustom), fail-open: bila
  kompresi gagal, request asli dikirim apa adanya.
- Tray icon, dashboard lokal di browser bawaan, autostart opsional
  saat Windows login.
- Tanpa installer: satu EXE portabel.

## Cara pakai

1. Klik dua kali `NFPRouter.exe`.
2. Ikon oranye NFPRouter muncul di tray (dekat jam) dan dashboard
   terbuka di browser bawaan. Badge **Layanan aktif** berarti siap.
3. Menu **Tambah**: isi provider (Base URL, model, API key), simpan,
   lalu **Tes koneksi** di menu Provider.
4. Menu **Inject ke Agent**: pilih agent → **Hubungkan** → periksa
   pratinjau → **Ya, Hubungkan** → restart agent tersebut.
5. Di agent pakai model **auto**.
6. Keluar: klik kanan ikon tray → **Keluar**. Klik ikon tray membuka
   dashboard lagi.

### Peringatan SmartScreen (EXE belum ditandatangani)

Windows mungkin menampilkan **"Windows protected your PC"** karena EXE
ini belum ditandatangani sertifikat code-signing. Bila kamu yakin file
ini dari sumber yang benar: klik **More info**, lalu **Run anyway**.
NFPRouter hanya mendengarkan `127.0.0.1:20128` (loopback, tidak
terbuka ke jaringan/LAN).

## Endpoint

| Kebutuhan | Base URL | Model |
| --- | --- | --- |
| OpenAI-compatible (OpenCode, Hermes, Continue, Aider) | `http://127.0.0.1:20128/v1` | `auto` |
| Claude Code / Claude Desktop (Anthropic) | `http://127.0.0.1:20128` (tanpa `/v1`) | `auto` |
| Codex CLI (Responses API) | `http://127.0.0.1:20128/v1` | `auto` |
| Antigravity IDE (gateway openai) | `http://127.0.0.1:20128` (tanpa `/v1`) | dari daftar model gateway |

API key untuk semua agent adalah **Local API Key** di Beranda
(bukan API key provider — key provider tidak disebar ke agent).

## Inject ke Agent: Hubungkan / Putuskan

Prinsipnya sama untuk semua agent: **Hubungkan** menampilkan pratinjau
perubahan (Local API Key ter-mask), membuat **backup otomatis**
konfigurasi asal, baru menulis sesudah kamu konfirmasi. **Putuskan /
Kembalikan** memulihkan file asal persis dari backup (bila file asal
belum ada, file hasil inject dihapus). Restart agent sesudah
Hubungkan maupun Putuskan. Detail per agent (file konfigurasi yang
diubah: Claude Code, OpenCode, Hermes Agent, Antigravity IDE, Codex
CLI, Continue, Aider; Claude Desktop lewat panduan gateway resmi di
dashboard) ditampilkan di dashboard sebelum kamu menyetujui.

Peringatan khusus Antigravity IDE: mode gateway dan login Google
saling meniadakan — selama gateway aktif, login Google tidak dipakai,
dan Antigravity harus direstart penuh sesudah Hubungkan/Putuskan.

## Keamanan dan privasi

- **Loopback only.** Dashboard dan API hanya mendengarkan
  `127.0.0.1:20128`; tidak terbuka ke LAN/internet. Menu manajemen
  butuh token dashboard yang dibuat ulang tiap NFPRouter dijalankan
  (buka dashboard dari ikon tray).
- **Prompt dan API key hanya ke provider pilihanmu.** Request dari
  agent diteruskan ke provider yang kamu konfigurasi sendiri, memakai
  API key yang kamu isi. NFPRouter tidak mengirim prompt, key, atau
  telemetri ke server penulis atau pihak ketiga lain.
- **Konfigurasi lokal.** Data tersimpan di
  `%APPDATA%\NFPRouter\config.json` (provider + Local API Key +
  Token Saver), backup konfigurasi agent di
  `%APPDATA%\NFPRouter\backups\`, dan token inject lokal di
  `%APPDATA%\NFPRouter\inject-token.txt` (untuk aplikasi pengirim
  lokal seperti Pencari AI Gratis; provider dari aplikasi pengirim
  tidak pernah tersimpan otomatis — selalu ada dialog konfirmasi di
  dashboard, dan API key provider diisi di dialog itu).
- Log dashboard tidak menyimpan isi prompt maupun nilai API key.
- Tanpa MITM, tanpa OAuth langganan, tanpa tunnel. Tidak ada
  perubahan konfigurasi sistem/agent tanpa pratinjau + konfirmasi.

## Uninstall

Tidak ada installer, jadi uninstall cukup:

1. Keluar dari NFPRouter (klik kanan ikon tray → **Keluar**) dan
   matikan autostart bila pernah dinyalakan (toggle di Beranda).
2. Bila pernah Hubungkan agent, gunakan **Putuskan** di menu Inject
   ke Agent lebih dulu agar konfigurasi agent kembali seperti asal.
3. Hapus file `NFPRouter.exe`.
4. Hapus folder `%APPDATA%\NFPRouter\` (konfigurasi, backup, token).

## Build dari source

Prasyarat: Rust stable + MSVC Build Tools di Windows.

Ikon disimpan sebagai base64 teks di `assets/icon.ico.b64` agar
repo bebas binary; decode dulu ke `icon.ico` di root (path yang
dibaca `app.rc`), sama seperti langkah di workflow CI:

```powershell
$b64 = (Get-Content assets/icon.ico.b64 -Raw) -replace '\s', ''
[IO.File]::WriteAllBytes('icon.ico', [Convert]::FromBase64String($b64))
cargo test --locked
cargo build --release --locked
# hasil: target\release\NFPRouter.exe
```

Rilis resmi dibangun di GitHub Actions (`windows-latest`,
`.github/workflows/release.yml`) dari source di repo ini.

## Lisensi

MIT — lihat [LICENSE](LICENSE). Ikon NFPRouter termasuk dalam lisensi
MIT proyek ini. Dependensi pihak ketiga: lihat
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Disclaimer

NFPRouter adalah proyek pribadi ADHYNFP dan **tidak berafiliasi,
tidak didukung, dan tidak di-endorse** oleh provider AI atau pembuat
agent mana pun yang disebut di dokumen ini (termasuk Anthropic,
OpenAI, Google, dan lainnya). Nama produk pihak ketiga disebut hanya
untuk menjelaskan kompatibilitas. Kamu bertanggung jawab atas akun,
API key, dan kepatuhanmu pada ketentuan layanan provider yang kamu
pakai.

## About

NFPRouter — Author **ADHYNFP**. Halaman About juga ada di dashboard
dan menu tray (klik kanan ikon tray → About NFPRouter).

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org)

Catatan status: penandatanganan SignPath untuk proyek ini sedang
dipersiapkan dan belum aktif; teks di atas adalah kebijakan yang
berlaku begitu proyek diterima dan rilis bertanda tangan diterbitkan.

Team roles:

- Authors: [ADHYNFP](https://github.com/cpm-maintenance) <!-- link profil pemilik -->
- Reviewers: [ADHYNFP](https://github.com/cpm-maintenance) <!-- link profil pemilik -->
- Approvers: [ADHYNFP](https://github.com/cpm-maintenance) <!-- link profil pemilik -->

Privacy policy: This program will not transfer any information to
other networked systems unless specifically requested by the user or
the person installing or operating it. (Rinciannya di bagian
"Keamanan dan privasi" di atas: prompt dan API key hanya diteruskan
ke provider AI yang dikonfigurasi sendiri oleh pengguna.)
