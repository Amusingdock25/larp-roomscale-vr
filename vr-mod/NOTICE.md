# Notices

The VR mod (`crates/larp-gpu/src/vr/`, the VR-related changes in `larp-game` and `larp-hle`, and `vr-mod/`) is
licensed GPL-3.0-or-later, like larp. It is an unofficial fan project, not affiliated with or endorsed by Rockstar
Games, Take-Two Interactive, the larp project or the VIctory project. All game names are the property of their
owners and are used only to say what the mod works with.

Third-party material in this folder or in the VR code:

- **Noto Sans** (Google, SIL Open Font License 1.1, https://openfontlicense.org): glyphs baked into
  `crates/larp-gpu/src/vr/ui_font.bin` by `tools/vr-ui-atlas.py`. The font is bundled under the OFL; the font
  software itself is not sold on its own.
- **Monado patches** (`tools/patches/monado-*.patch`): back-ports of upstream Monado commits (Boost Software
  License 1.0, https://gitlab.freedesktop.org/monado/monado).
- **`tools/patches/wineserver-view-tree.patch`**: from the VIctory project (GPL-3.0), a patch to Wine (LGPL-2.1+).

Not included, fetched by the user (see README.md): the game, vkd3d-proton (LGPL-2.1), Microsoft's D3D compiler DLLs,
AMD FidelityFX SDK DLLs, DirectXShaderCompiler, Proton, Monado and WayVR sources (cloned by the build scripts).
