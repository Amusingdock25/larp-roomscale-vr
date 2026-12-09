#!/usr/bin/env bash
# Proves, from inside the same sandbox the game runs in, that nothing can leave
# the machine. Run after any change to tools/lib/sandbox.sh.
#   tools/sandbox-selftest.sh
#   SANDBOX_XR=1 tools/sandbox-selftest.sh   with the VR bind (monado-service running, tools/monado.sh)
set -uo pipefail
. "$(dirname "$0")/lib/sandbox.sh"
sandbox_dirs
sandbox_args || exit 1
probe=$(cat <<'EOF'
import os, socket, sys
fail = 0
def check(name, ok, detail=""):
    global fail
    print(("PASS " if ok else "FAIL ") + name + (f"  ({detail})" if detail else ""))
    fail |= not ok
ifaces = sorted(l.split(":")[0].strip() for l in open("/proc/net/dev").readlines()[2:])
check("only loopback interface exists", ifaces in (["lo"], []), f"interfaces={ifaces}")
routes = open("/proc/net/route").read().strip().splitlines()[1:]
check("no IPv4 routes", not routes, f"{len(routes)} routes")
for host, port in (("1.1.1.1", 443), ("8.8.8.8", 53), ("2606:4700:4700::1111", 443)):
    fam = socket.AF_INET6 if ":" in host else socket.AF_INET
    try:
        s = socket.socket(fam, socket.SOCK_STREAM); s.settimeout(3); s.connect((host, port))
        check(f"TCP to {host}:{port} blocked", False, "CONNECTED")
    except OSError as e:
        check(f"TCP to {host}:{port} blocked", True, e.strerror)
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.sendto(b"x", ("8.8.8.8", 53))
    check("UDP send blocked", False, "SENT")
except OSError as e:
    check("UDP send blocked", True, e.strerror)
try:
    socket.getaddrinfo("xboxlive.com", 443)
    check("DNS resolution blocked", False, "RESOLVED")
except OSError as e:
    check("DNS resolution blocked", True, str(e))
rt = os.environ.get("XDG_RUNTIME_DIR", "")
for p in ("/run/dbus/system_bus_socket", f"{rt}/bus", "/run/systemd/resolve/io.systemd.Resolve",
          "/run/nscd/socket", "/tmp/.X11-unix", f"{rt}/steam", os.path.expanduser("~/.steam")):
    check(f"no {p}", not os.path.exists(p))
check("real $HOME hidden", not os.path.exists("/home/" + os.environ.get("REALUSER", "nobody") + "/.ssh"))
game = os.environ["GAME_DIR"]
try:
    open(os.path.join(game, "selftest-write"), "w")
    check("game dump read-only", False, "WROTE")
except OSError as e:
    check("game dump read-only", True, e.strerror)
check("GPU visible", os.path.exists("/dev/dri/renderD128"))
xr = os.environ.get("XR_RUNTIME_JSON")
if xr:  # SANDBOX_XR=1: only the Monado socket and its read-only install are added
    sock = f"{rt}/monado_comp_ipc"
    try:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); s.connect(sock); s.close()
        check("XR: monado-service socket reachable", True)
    except OSError as e:
        check("XR: monado-service socket reachable", False, e.strerror)
    try:
        open(os.path.join(os.path.dirname(xr), "selftest-write"), "w")
        check("XR: Monado install read-only", False, "WROTE")
    except OSError as e:
        check("XR: Monado install read-only", True, e.strerror)
    extra = sorted(set(os.listdir(rt)) - {"monado_comp_ipc", "pipewire-0", "pulse", os.environ.get("WAYLAND_DISPLAY", "")})
    check("XR: nothing else new in XDG_RUNTIME_DIR", not extra, f"{extra}")
print("\nRESULT:", "ALL PASS" if not fail else "FAILURES ABOVE")
sys.exit(fail)
EOF
)
exec "${SANDBOX[@]}" --setenv GAME_DIR "$GAME_DIR" --setenv REALUSER "$(id -un)" \
  /usr/bin/python3 -I -c "$probe"
