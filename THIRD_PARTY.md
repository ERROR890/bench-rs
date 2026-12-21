# Third-party notices

## Dora Bench and benchmark kits

The Rust backend and the two bundled kits come from [ERROR890/bench-rs v0.1.2-rc10](https://github.com/ERROR890/bench-rs/tree/14bd340592f327de21fdd30440f7af0c636e65da).
Copyright (C) 2026 ERROR890. The application code is GPL-3.0-only. See [LICENSE](LICENSE) and [modification notice](CREDITS.md).

Standard Kit is in `assets/kit4` and `assets/activity-bench-kit.zip`. Alternate Kit is in
`assets/kit3` and `assets/kit3.zip`. Both archives are embedded in the executable.
The actiVIty kit material and supplied save data remain under their respective owners’ terms.
The project owner confirmed permission to redistribute those files intact. This notice grants no additional rights to them.

Both kits include Intel PresentMon 2.6.1, copyright (C) 2017-2024 Intel Corporation.
The MIT license and disclaimer accompany [Kit4](assets/kit4/tools/PresentMon-LICENSE.txt)
and [Kit3](assets/kit3/tools/PresentMon-LICENSE.txt) and are in both ZIPs.

## Rust packages

Direct dependencies include iced and rfd (MIT), image, serde, serde_json,
sha2 and base64 (MIT or Apache-2.0), walkdir (Unlicense or MIT), tokio (MIT) and zip (MIT).
[Cargo.lock](Cargo.lock) pins the versions. Release packages include the dependency
sources, manifests, copyright notices and license files under `vendor/` in the
corresponding source archive. Where packages offer an alternative to GPL-2.0-only
or LGPL, this build uses the permissive option.
