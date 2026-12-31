# Third-Party Notices — NFPRouter

NFPRouter sendiri berlisensi MIT (lihat [LICENSE](LICENSE)).
Komponen pihak ketiga berikut dipakai dalam build Windows dan tetap
berlisensi menurut lisensi masing-masing. Versi persis terkunci di
`Cargo.lock`; teks lisensi lengkap tiap crate tersedia di
https://crates.io/crates/<nama> dan di dalam paket crate-nya.

## Dependensi langsung

| Crate | Versi | Lisensi |
| --- | --- | --- |
| tiny_http | 0.12.2 | MIT OR Apache-2.0 |
| ureq | 2.12.1 | MIT OR Apache-2.0 |
| serde | 1.0.230 | MIT OR Apache-2.0 |
| serde_json | 1.0.158 | MIT OR Apache-2.0 |
| serde_yaml | 0.9.34+deprecated | MIT OR Apache-2.0 |
| getrandom | 0.3.4 | MIT OR Apache-2.0 |
| windows-sys (Windows) | 0.59.0 | MIT OR Apache-2.0 |
| embed-resource (build) | 3.0.12 | MIT |

## Komponen transitif yang patut disebut

- **ring** — Apache-2.0 AND ISC (termasuk kode turunan BoringSSL).
- **rustls** — Apache-2.0 OR ISC OR MIT.
- **webpki-roots** — CDLA-Permissive-2.0 (data root CA Mozilla).
- **Data ICU/unicode** (crate `icu_*`/`unicode-*`) — Unicode-3.0;
  `unicode-ident` — (MIT OR Apache-2.0) AND Unicode-3.0.
- Dependensi transitif lain di `Cargo.lock` berlisensi permisif
  (MIT, Apache-2.0, ISC, Zlib, 0BSD, Unlicense, BSD-3-Clause,
  BSL-1.0). Tidak ada komponen GPL/LGPL/AGPL/MPL/proprietary dalam
  build Windows.

## Sistem

- NFPRouter tidak membundel runtime pihak ketiga; EXE hanya memakai
  DLL sistem Windows dan Microsoft Visual C++ Runtime
  (`VCRUNTIME140`) yang merupakan komponen sistem pengguna.
