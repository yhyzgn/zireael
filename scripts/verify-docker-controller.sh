#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${BIN:-$ROOT/target/release/zireael-cli}"
DEFAULT_IP="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="src"){print $(i+1); exit}}')"
DEFAULT_IP="${DEFAULT_IP:-127.0.0.1}"
HBBS="${HBBS:-${DEFAULT_IP}:21116}"
RELAY="${RELAY:-${DEFAULT_IP}:21117}"
RELAY_KEY="${RELAY_KEY:-RCAk3+nz556ZC+k8rnX1wopRsCnthla7uoThkoWbHzY=}"
if [[ -z "${IMAGE:-}" ]]; then
  for cand in python:3.12-slim redis:latest rust:1.95-alpine; do
    if docker image inspect "$cand" >/dev/null 2>&1; then
      IMAGE="$cand"
      break
    fi
  done
  IMAGE="${IMAGE:-python:3.12-slim}"
fi

if [[ ! -x "$BIN" ]]; then
  echo "missing executable: $BIN" >&2
  exit 1
fi

TMPD="$(mktemp -d)"
trap 'rm -rf "$TMPD"' EXIT
mkdir -p "$TMPD/ctrl-state"

HOST_FP="$("$BIN" host-info | python3 -c 'import sys,json; print(json.load(sys.stdin)["host_fp"])')"
WRONG_FP="0000000000000000000000000000000000000000000000000000000000000000"

cat >"$TMPD/profile.json" <<EOF
{
  "name": "Fedora Host (Docker Controller Test)",
  "hbbs": "$HBBS",
  "relay": "$RELAY",
  "relay_key": "$RELAY_KEY",
  "peer_id": "zr-docker-target",
  "peer_fp": "$HOST_FP"
}
EOF

docker_zr() {
  docker run --rm -i \
    --user "$(id -u):$(id -g)" \
    --hostname zr-docker-ctrl \
    -v "$BIN:/usr/local/bin/zireael-cli:ro" \
    -v "$TMPD/ctrl-state:/state" \
    -v "$TMPD/profile.json:/tmp/profile.json:ro" \
    -v /lib64/libstdc++.so.6:/opt/host-lib/libstdc++.so.6:ro \
    -v /lib64/libpipewire-0.3.so.0:/opt/host-lib/libpipewire-0.3.so.0:ro \
    -v /lib64/libgcc_s.so.1:/opt/host-lib/libgcc_s.so.1:ro \
    -v /lib64/libm.so.6:/opt/host-lib/libm.so.6:ro \
    -v /lib64/libc.so.6:/opt/host-lib/libc.so.6:ro \
    -v /lib64/ld-linux-x86-64.so.2:/opt/host-lib/ld-linux-x86-64.so.2:ro \
    -e HOME=/state \
    "$IMAGE" \
    /opt/host-lib/ld-linux-x86-64.so.2 --library-path /opt/host-lib /usr/local/bin/zireael-cli "$@"
}

start_host() {
  local id="$1"
  local errf="$2"
  shift 2
  "$BIN" host --hbbs "$HBBS" --id "$id" --relay "$RELAY" --relay-key "$RELAY_KEY" --policy-file "$TMPD/policy.json" "$@" --max-frames 0 2>"$errf" &
  HOST_PID=$!
  for _ in $(seq 1 60); do
    if grep -q '"role":"host"' "$errf" 2>/dev/null; then
      break
    fi
    sleep 0.1
  done
  sleep 0.3
}

CTRL_FP="$(docker_zr host-info --identity-file /state/controller-identity.key | python3 -c 'import sys,json; print(json.load(sys.stdin)["host_fp"])')"
echo "host_fp=$HOST_FP"
echo "docker_ctrl_fp=$CTRL_FP"
if [[ "$CTRL_FP" == "$HOST_FP" ]]; then
  echo "FAIL: container controller identity matched host identity" >&2
  exit 1
fi

echo "=== [1/8] Docker controller check-profile + import-config ==="
docker_zr import-config --file /tmp/profile.json --dest /state/.local/state/zireael/profile.json >/dev/null
docker_zr check-profile --profile /state/.local/state/zireael/profile.json

echo "=== [2/8] MITM fail-closed: Docker controller with wrong peer_fp ==="
ID_MITM="zr-d-mitm-$$"
start_host "$ID_MITM" "$TMPD/mitm.err" --accept-any-once
set +e
docker_zr connect --hbbs "$HBBS" --peer-id "$ID_MITM" --relay "$RELAY" --relay-key "$RELAY_KEY" --peer-fp "$WRONG_FP" --identity-file /state/controller-identity.key --frames 1 >"$TMPD/mitm.out" 2>"$TMPD/mitm-c.err"
MITM_C_RC=$?
wait "$HOST_PID"
MITM_H_RC=$?
set -e
echo "mitm_ctrl_rc=$MITM_C_RC mitm_host_rc=$MITM_H_RC"
if [[ "$MITM_C_RC" -eq 0 ]]; then
  echo "FAIL: wrong peer_fp was accepted!" >&2
  exit 1
fi
cat "$TMPD/mitm-c.err"

echo "=== [3/8] Host pinned allow-list rejects untrusted key ==="
ID_DENY="zr-d-deny-$$"
start_host "$ID_DENY" "$TMPD/deny.err" --allow-peer-fp "$WRONG_FP"
set +e
docker_zr connect --hbbs "$HBBS" --peer-id "$ID_DENY" --relay "$RELAY" --relay-key "$RELAY_KEY" --peer-fp "$HOST_FP" --identity-file /state/controller-identity.key --frames 1 >"$TMPD/deny.out" 2>"$TMPD/deny-c.err"
DENY_C_RC=$?
wait "$HOST_PID"
DENY_H_RC=$?
set -e
echo "deny_ctrl_rc=$DENY_C_RC deny_host_rc=$DENY_H_RC"
if [[ "$DENY_C_RC" -eq 0 || "$DENY_H_RC" -eq 0 ]]; then
  echo "FAIL: host accepted unpinned controller!" >&2
  exit 1
fi

echo "=== [4/8] Host pinned to docker_ctrl_fp: 10-frame 4K DP-1 benchmark ==="
ID_BENCH="zr-d-bench-$$"
start_host "$ID_BENCH" "$TMPD/bench.err" --allow-peer-fp "$CTRL_FP" --allow-input
docker_zr connect --hbbs "$HBBS" --peer-id "$ID_BENCH" --relay "$RELAY" --relay-key "$RELAY_KEY" --peer-fp "$HOST_FP" --identity-file /state/controller-identity.key --frames 10 >"$TMPD/bench.out"
BENCH_C_RC=$?
wait "$HOST_PID"
BENCH_H_RC=$?
echo "bench_ctrl_rc=$BENCH_C_RC bench_host_rc=$BENCH_H_RC"
cat "$TMPD/bench.err"
python3 - "$TMPD/bench.out" <<'PY'
import json, sys, statistics
d = json.load(open(sys.argv[1]))
fs = d["frames"]
print("can_input:", d["can_input"], "streams:", [(s["index"], s["mapping_id"], f'{s["width"]}x{s["height"]}') for s in d["streams"]])
for f in fs:
    print(f'  seq={f["seq"]} {f["display"]} {f["width"]}x{f["height"]} full={f["is_full"]} tiles={f["tiles"]} bytes={f["wire_bytes"]} diff={f["diff_px"]} ms={f["ms"]}')
deltas = [f["ms"] for f in fs if not f["is_full"]]
if deltas:
    print(f'DELTAS ({len(deltas)}): min={min(deltas)}ms p50={statistics.median(deltas)}ms max={max(deltas)}ms')
assert all(f["diff_px"] == 0 for f in fs)
PY

echo "=== [5/8] Docker --viewer-stream: DP-1 -> pointer_abs -> HDMI-A-1 -> stop ==="
ID_VW="zr-d-viewer-$$"
start_host "$ID_VW" "$TMPD/vw.err" --allow-peer-fp "$CTRL_FP" --allow-input
python3 - "$TMPD" "$BIN" "$HBBS" "$ID_VW" "$RELAY" "$RELAY_KEY" "$HOST_FP" "$IMAGE" "$(id -u):$(id -g)" <<'PY'
import json, struct, subprocess, sys
tmpd, bin_p, hbbs, pid, relay, key, fp, image, uid_gid = sys.argv[1:10]
cmd = [
    "docker", "run", "--rm", "-i", "--user", uid_gid, "--hostname", "zr-docker-ctrl",
    "-v", f"{bin_p}:/usr/local/bin/zireael-cli:ro",
    "-v", f"{tmpd}/ctrl-state:/state",
    "-v", "/lib64/libstdc++.so.6:/opt/host-lib/libstdc++.so.6:ro",
    "-v", "/lib64/libpipewire-0.3.so.0:/opt/host-lib/libpipewire-0.3.so.0:ro",
    "-v", "/lib64/libgcc_s.so.1:/opt/host-lib/libgcc_s.so.1:ro",
    "-v", "/lib64/libm.so.6:/opt/host-lib/libm.so.6:ro",
    "-v", "/lib64/libc.so.6:/opt/host-lib/libc.so.6:ro",
    "-v", "/lib64/ld-linux-x86-64.so.2:/opt/host-lib/ld-linux-x86-64.so.2:ro",
    "-e", "HOME=/state",
    image,
    "/opt/host-lib/ld-linux-x86-64.so.2", "--library-path", "/opt/host-lib",
    "/usr/local/bin/zireael-cli",
    "connect", "--hbbs", hbbs, "--peer-id", pid, "--relay", relay, "--relay-key", key,
    "--peer-fp", fp, "--identity-file", "/state/controller-identity.key",
    "--frames", "0", "--viewer-stream",
]
p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def read_exact(n):
    buf = b""
    while len(buf) < n:
        c = p.stdout.read(n - len(buf))
        if not c:
            return None
        buf += c
    return buf
events, frames = [], []
node_id, target_stream, switched, stopped = None, 0, False, False
while True:
    hdr = read_exact(5)
    if hdr is None:
        break
    tag = hdr[0]
    plen = struct.unpack("<I", hdr[1:5])[0]
    payload = read_exact(plen)
    if payload is None:
        break
    if tag == 1:
        obj = json.loads(payload.decode())
        events.append(obj)
        if obj.get("kind") == "host_ready":
            node_id = obj["streams"][0]["node_id"]
            target_stream = 1 if len(obj["streams"]) > 1 else 0
        elif obj.get("kind") == "frame_stats":
            if not switched:
                switched = True
                p.stdin.write((json.dumps({"cmd": "pointer_abs", "node_id": node_id, "x": 640.0, "y": 400.0}) + "\n").encode())
                if target_stream != 0:
                    p.stdin.write((json.dumps({"cmd": "switch_stream", "index": target_stream}) + "\n").encode())
                p.stdin.flush()
            elif ((target_stream != 0 and any(f[1] == target_stream for f in frames)) or (target_stream == 0 and len(frames) >= 2)) and not stopped:
                stopped = True
                p.stdin.write((json.dumps({"cmd": "stop"}) + "\n").encode())
                p.stdin.flush()
                p.stdin.close()
    elif tag == 2:
        w, h, sidx, rlen = struct.unpack("<IIII", payload[:16])
        frames.append(("full", sidx, w, h, plen + 5))
    elif tag == 3:
        w, h, sidx, tcnt = struct.unpack("<IIII", payload[:16])
        frames.append(("patch", sidx, w, h, tcnt, plen + 5))
rc = p.wait(timeout=15)
err = p.stderr.read().decode().strip()
print("docker_viewer_rc:", rc, "events:", [e.get("kind") for e in events], "frames:", frames, "stderr:", err)
for e in events:
    if e.get("kind") == "frame_stats":
        print(f'  viewer_stats seq={e["seq"]} {e["display"]} stream={e["stream_index"]} {e["width"]}x{e["height"]} full={e["is_full"]} tiles={e["tiles"]} wire={e["wire_bytes"]}B pipe={e.get("pipe_bytes", 0)}B ms={e["ms"]}')
assert rc == 0 and len(frames) >= 2 and any(f[1] == target_stream for f in frames)
PY
wait "$HOST_PID"
VW_H_RC=$?
echo "viewer_host_rc=$VW_H_RC"
cat "$TMPD/vw.err"

echo "=== [6/8] 3 consecutive cold-start reconnects from Docker controller ==="
for i in 1 2 3; do
  ID_R="zr-d-reconn-$i-$$"
  start_host "$ID_R" "$TMPD/reconn-$i.err" --allow-peer-fp "$CTRL_FP" --allow-input
  docker_zr connect --hbbs "$HBBS" --peer-id "$ID_R" --relay "$RELAY" --relay-key "$RELAY_KEY" --peer-fp "$HOST_FP" --identity-file /state/controller-identity.key --frames 2 >"$TMPD/reconn-$i.out"
  RC_C=$?
  wait "$HOST_PID"
  RC_H=$?
  echo "  reconnect $i/3: ctrl_rc=$RC_C host_rc=$RC_H"
  if [[ "$RC_C" -ne 0 || "$RC_H" -ne 0 ]]; then
    echo "FAIL on reconnect $i" >&2
    exit 1
  fi
done

echo "=== [7/8] Live mid-session revocation terminates host & notifies controller ==="
ID_REV="zr-d-revoke-$$"
start_host "$ID_REV" "$TMPD/rev.err" --allow-peer-fp "$CTRL_FP" --allow-input
python3 - "$TMPD" "$BIN" "$HBBS" "$ID_REV" "$RELAY" "$RELAY_KEY" "$HOST_FP" "$CTRL_FP" "$IMAGE" "$(id -u):$(id -g)" <<'PY'
import json, struct, subprocess, sys
tmpd, bin_p, hbbs, pid, relay, key, fp, ctrl_fp, image, uid_gid = sys.argv[1:11]
cmd = [
    "docker", "run", "--rm", "-i", "--user", uid_gid, "--hostname", "zr-docker-ctrl",
    "-v", f"{bin_p}:/usr/local/bin/zireael-cli:ro",
    "-v", f"{tmpd}/ctrl-state:/state",
    "-v", "/lib64/libstdc++.so.6:/opt/host-lib/libstdc++.so.6:ro",
    "-v", "/lib64/libpipewire-0.3.so.0:/opt/host-lib/libpipewire-0.3.so.0:ro",
    "-v", "/lib64/libgcc_s.so.1:/opt/host-lib/libgcc_s.so.1:ro",
    "-v", "/lib64/libm.so.6:/opt/host-lib/libm.so.6:ro",
    "-v", "/lib64/libc.so.6:/opt/host-lib/libc.so.6:ro",
    "-v", "/lib64/ld-linux-x86-64.so.2:/opt/host-lib/ld-linux-x86-64.so.2:ro",
    "-e", "HOME=/state",
    image,
    "/opt/host-lib/ld-linux-x86-64.so.2", "--library-path", "/opt/host-lib",
    "/usr/local/bin/zireael-cli",
    "connect", "--hbbs", hbbs, "--peer-id", pid, "--relay", relay, "--relay-key", key,
    "--peer-fp", fp, "--identity-file", "/state/controller-identity.key",
    "--frames", "0", "--viewer-stream",
]
p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
def read_exact(n):
    buf = b""
    while len(buf) < n:
        c = p.stdout.read(n - len(buf))
        if not c:
            return None
        buf += c
    return buf
revoked = False
did_revoke = False
while True:
    hdr = read_exact(5)
    if hdr is None:
        break
    tag = hdr[0]
    plen = struct.unpack("<I", hdr[1:5])[0]
    payload = read_exact(plen)
    if payload is None:
        break
    if tag == 1:
        obj = json.loads(payload.decode())
        if obj.get("kind") == "frame_stats" and not did_revoke:
            did_revoke = True
            subprocess.run(
                [bin_p, "policy-revoke", "--policy-file", f"{tmpd}/policy.json", "--peer-fp", ctrl_fp],
                check=True, stdout=subprocess.DEVNULL,
            )
        elif obj.get("kind") == "revoked":
            revoked = True
            break
p.stdin.close()
rc = p.wait(timeout=10)
print("live_revoke_ctrl_rc:", rc, "revoked_event:", revoked)
assert revoked and rc != 0
PY
wait "$HOST_PID"
REV_H_RC=$?
echo "live_revoke_host_rc=$REV_H_RC"
cat "$TMPD/rev.err"
grep -q '"event":"session_revoked"' "$TMPD/rev.err"

echo "=== [8/8] Post-restart fail-closed: revoked peer & global pause persist ==="
ID_AFTER="zr-d-after-$$"
start_host "$ID_AFTER" "$TMPD/after.err" --allow-peer-fp "$CTRL_FP" --allow-input
set +e
docker_zr connect --hbbs "$HBBS" --peer-id "$ID_AFTER" --relay "$RELAY" --relay-key "$RELAY_KEY" --peer-fp "$HOST_FP" --identity-file /state/controller-identity.key --frames 1 >"$TMPD/after.out" 2>"$TMPD/after-c.err"
AFTER_C_RC=$?
wait "$HOST_PID"
AFTER_H_RC=$?
set -e
echo "post_revoke_ctrl_rc=$AFTER_C_RC post_revoke_host_rc=$AFTER_H_RC"
grep -q '"reason":"GrantRevoked"' "$TMPD/after.err"
if [[ "$AFTER_C_RC" -eq 0 || "$AFTER_H_RC" -eq 0 ]]; then
  echo "FAIL: revoked peer was allowed after host restart!" >&2
  exit 1
fi

"$BIN" policy-pause --policy-file "$TMPD/policy.json" --paused true >/dev/null
set +e
"$BIN" host --hbbs "$HBBS" --id "zr-d-paused-$$" --relay "$RELAY" --relay-key "$RELAY_KEY" --policy-file "$TMPD/policy.json" --accept-any-once --max-frames 1 2>"$TMPD/paused.err"
PAUSED_H_RC=$?
set -e
echo "paused_host_rc=$PAUSED_H_RC"
grep -q '"reason":"HostPolicyPaused"' "$TMPD/paused.err"
if [[ "$PAUSED_H_RC" -eq 0 ]]; then
  echo "FAIL: paused host started accepting connections!" >&2
  exit 1
fi
"$BIN" policy-pause --policy-file "$TMPD/policy.json" --paused false >/dev/null
echo "ALL_DOCKER_CONTROLLER_CHECKS_PASSED"
