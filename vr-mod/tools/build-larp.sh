#!/usr/bin/env bash
# Builds larp with the VR mod (this repository) for Windows with cargo-xwin, inside a bubblewrap sandbox (no access
# to your home folder beyond the Rust/cargo-xwin caches), plus a Linux dxc (DXC_DIR, default vr-mod/deps/dxc: dxc,
# libdxcompiler.so, libdxil.so from a DirectXShaderCompiler Linux release, 1.9 tested) for larp's replacement shaders.
# Needs: rustup (the toolchain in rust-toolchain.toml is installed on first use) and cargo-xwin
# (cargo install --locked cargo-xwin). The first build downloads crates and Microsoft's CRT/SDK headers
# (XWIN_ACCEPT_LICENSE=1 below accepts Microsoft's licence for those files: read it if you have not).
#   tools/build-larp.sh                 release (what tools/run.sh runs)
#   PROFILE=diag tools/build-larp.sh    larp's diag profile (+ diagnostics feature)
# Output: target/x86_64-pc-windows-msvc/<profile>/larp.exe (+ target/shader-replace/) at the repository root
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SRC="${LARP_SRC:-$(cd "$ROOT/.." && pwd)}"
PROFILE="${PROFILE:-release}"
CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
XWIN_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/cargo-xwin"
DXC_DIR="$(readlink -f "${DXC_DIR:-$ROOT/deps/dxc}")"
[ -x "$DXC_DIR/dxc" ] || { echo "no dxc in $DXC_DIR (vr-mod/README.md \"Setup\")" >&2; exit 1; }
mkdir -p "$CARGO_HOME" "$RUSTUP_HOME" "$XWIN_CACHE"
cmd=(cargo xwin build --locked --target x86_64-pc-windows-msvc --profile "$PROFILE" -p larp)
[ "$PROFILE" = diag ] && cmd+=(--features diagnostics)
exec bwrap \
  --die-with-parent --new-session \
  --unshare-user --unshare-pid --unshare-ipc --unshare-uts --unshare-cgroup \
  --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 --symlink usr/bin /sbin \
  --ro-bind /etc /etc --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run \
  --ro-bind-try /run/systemd/resolve /run/systemd/resolve \
  --tmpfs "$HOME" \
  --bind "$SRC" "$SRC" \
  --ro-bind "$DXC_DIR" "$DXC_DIR" \
  --bind "$CARGO_HOME" "$CARGO_HOME" \
  --bind "$RUSTUP_HOME" "$RUSTUP_HOME" \
  --bind "$XWIN_CACHE" "$XWIN_CACHE" \
  --chdir "$SRC" \
  --clearenv \
  --setenv HOME "$HOME" --setenv PATH "$CARGO_HOME/bin:/usr/bin" \
  --setenv CARGO_HOME "$CARGO_HOME" --setenv RUSTUP_HOME "$RUSTUP_HOME" \
  --setenv XWIN_CACHE_DIR "$XWIN_CACHE" --setenv XWIN_ACCEPT_LICENSE 1 \
  --setenv DXC "$DXC_DIR/dxc" --setenv LD_LIBRARY_PATH "$DXC_DIR" \
  --setenv TERM "${TERM:-xterm}" \
  ${RUSTFLAGS:+--setenv CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS "$RUSTFLAGS"} \
  "${cmd[@]}"
