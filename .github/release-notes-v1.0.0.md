Rilis publik pertama NFPRouter untuk Windows — router AI lokal karya
ADHYNFP.

## Isi

- Satu endpoint lokal `127.0.0.1:20128` untuk Claude Code, OpenCode,
  Hermes Agent, Antigravity IDE, Claude Desktop, Codex CLI, Continue,
  dan Aider; model `auto`.
- Fallback antar-provider yang dikonfigurasi sendiri oleh pengguna.
- Inject ke Agent: Hubungkan/Putuskan dengan pratinjau, backup
  otomatis, dan konfirmasi.
- Token Saver (Mati / Aman / Agresif / Kustom), fail-open.
- Tray icon, dashboard lokal, autostart opsional. Tanpa installer.

## Unduhan

- `NFPRouter-v1.0.0-windows-x64.zip` — berisi `NFPRouter.exe`, README,
  LICENSE, THIRD_PARTY_NOTICES, ikon.
- `NFPRouter.exe` — EXE yang sama, tanpa ZIP.
- `SHA256SUMS.txt` — checksum SHA-256 ZIP dan EXE. Verifikasi sebelum
  menjalankan.

## Catatan keamanan

EXE rilis ini **belum ditandatangani** (code signing), jadi Windows
SmartScreen mungkin menampilkan "Windows protected your PC". Bila
checksum cocok dan file diunduh dari halaman rilis resmi ini: klik
**More info**, lalu **Run anyway**. Penandatanganan lewat SignPath
Foundation sedang dipersiapkan (menunggu persetujuan SignPath).

NFPRouter hanya mendengarkan loopback `127.0.0.1:20128`; prompt dan
API key hanya diteruskan ke provider yang kamu konfigurasi sendiri.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org)

Team roles dan privacy policy: lihat bagian "Code signing policy" di
README repo.
