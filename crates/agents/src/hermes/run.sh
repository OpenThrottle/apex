# One Hermes turn, in the sandbox OpenThrottle starts this in: $1 is hermes, $2 the prompt, the rest
# are flags of `hermes chat`. That command only asks a gateway to do the work, and starts one that
# outlives the run if it finds none, so the gateway is started here and stopped at the end.
hermes=$1 prompt=$2
shift 2
socket=$HERMES_HOME/gateway.sock
rm -f "$socket" "$socket.path"
"$hermes" gateway run --quiet --sessions-only --idle-exit >"$HERMES_HOME/gateway.out" 2>&1 </dev/null &
gateway=$!
stop() {
  kill -TERM "$gateway" 2>/dev/null
  n=0
  while kill -0 "$gateway" 2>/dev/null; do
    n=$((n + 1))
    [ "$n" -gt 50 ] && kill -KILL "$gateway" 2>/dev/null
    sleep 0.2
  done
}
trap stop EXIT
trap 'exit 143' HUP INT TERM
n=0
until [ -S "$socket" ] || [ -f "$socket.path" ]; do
  n=$((n + 1))
  if [ "$n" -gt 600 ] || ! kill -0 "$gateway" 2>/dev/null; then
    cat "$HERMES_HOME/gateway.out" >&2
    echo "the Hermes gateway did not start" >&2
    exit 1
  fi
  sleep 0.2
done
# A run with allowed commands is not --yolo: its config lists them, and the dangerous commands
# Hermes would ask about are refused unless listed.
yolo=--yolo
[ "${OT_HERMES_GATED:-}" = 1 ] && yolo=
printf %s "$prompt" | "$hermes" chat --oneshot --query-file - --format stream-json $yolo \
  --continue=openthrottle --create-if-missing "$@" &
wait $!
