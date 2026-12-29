## Built-in Gruvbox themes

The Android APK includes the attribution and MIT notices for Gruvbox, Gruvbox
Material, and the Conduit color palette adaptation. [Theme notices](app/assets/notices/Gruvbox-NOTICE.txt)

## Native terminal and fonts

- The VT parser, terminal state, and legacy input encoder use foot 1.28.0 at
  `ab33c9a19d626f8d0ac0bd1adfdba21946ada948` as a behavior reference.
  Copyright (c) 2019 Daniel Eklöf. [MIT notice](third_party/foot-MIT.txt) · [Source](https://codeberg.org/dnkl/foot/src/commit/ab33c9a19d626f8d0ac0bd1adfdba21946ada948)
- The terminal takes grapheme and width tables from the locked Rust Unicode
  crates. Their distributions carry the MIT and Apache-2.0 notices.
  [unicode-segmentation](https://crates.io/crates/unicode-segmentation) · [unicode-width](https://crates.io/crates/unicode-width)
- HarfRust carries the MIT notice for the HarfBuzz developers and Yevhenii
  Reizner, plus a separate Unicode data notice.
  [MIT notice](third_party/harfrust-LICENSE) · [Unicode notice](third_party/harfrust-LICENSE-UNICODE)
- Fontations supplies `skrifa` and `read-fonts` under MIT or Apache-2.0.
  Cantarell test data and the bundled Hack Nerd Font Mono retain their own
  licenses. [Fontations Apache-2.0](third_party/fontations-LICENSE-APACHE) · [Fontations MIT](third_party/fontations-LICENSE-MIT) · [Cantarell fixture](crates/fonts/tests/fixtures/) · [Bundled Hack font](app/fonts/)
- The font crate uses the simple edge-coloring approach in msdfgen v1.13 as a
  design reference. Copyright (c) 2014–2025 Viktor Chlumsky.
  [MIT notice](third_party/msdfgen-MIT.txt) · [Source](https://github.com/Chlumsky/msdfgen/tree/1874bcf7d9624ccc85b4bc9a85d78116f690f35b)

## Native GUI

The Android application uses egui 0.38 under MIT or Apache-2.0 with RUSerBox's
native Vulkan 1.3 dynamic-rendering overlay pass. The included epaint font
files carry the Hack, Ubuntu, Noto Emoji, and emoji icon font notices.
[egui](https://github.com/emilk/egui) · [Font notices](app/assets/notices/egui/)

## SFTP

`russh-sftp` 4.0.0 carries the Apache License, Version 2.0.
[License](third_party/russh-sftp-LICENSE) · [Source](https://github.com/AspectUnk/russh-sftp)
