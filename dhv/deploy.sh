#!/usr/bin/env bash

# Stop execution immediately if any command (like cargo install or build) fails
set -e

SERVER="root@ServerHost"

echo -e "\n[1/4] Installing latest dhv locally..."
cargo install --path ./crates/dhv

echo -e "\n[2/4] Syncing source to server..."
rsync -avz --exclude=target --exclude=.git ./ "${SERVER}:/usr/local/src/dhv/"

echo -e "\n[3/4] Building release on server..."
# If this build fails, the set -e at the top will automatically stop the script here
ssh "$SERVER" 'cd /usr/local/src/dhv && cargo build --release 2>&1'

echo -e "\n[4/4] Restarting and installing daemon..."

# Set up a named pipe (FIFO) so we can stream, monitor, and selectively kill the SSH process
TMP_DIR=$(mktemp -d)
FIFO="$TMP_DIR/deploy_out"
mkfifo "$FIFO"

# Clean up the temp directory when the script exits, regardless of how it exits
trap 'rm -rf "$TMP_DIR"' EXIT

# Run the restart sequence in the background, redirecting output to our FIFO pipe
ssh "$SERVER" '
  pkill -f "daemon: /usr/local/bin/dhvd" || true
  sleep 0.3
  pkill -f "/usr/local/bin/dhvd" || true
  rm -f /var/run/dhvd.pid
  sleep 2
  install -m 755 /usr/local/src/dhv/target/release/dhvd /usr/local/bin/dhvd
  install -m 755 /usr/local/src/dhv/target/release/dhv  /usr/local/bin/dhv
  service dhvd start &
' > "$FIFO" 2>&1 &

SSH_PID=$!

# Read from the FIFO line-by-line
while IFS= read -r line; do
    # Still output the lines for you to see
    echo "$line"

    if [[ "$line" == *"Starting dhvd."* ]]; then
        sleep 3
        # Kill the local SSH process to cleanly detach (mimics Ctrl+C)
        kill "$SSH_PID" 2>/dev/null || true
        break
    fi
done < "$FIFO"

# Wait on the PID just to suppress the background job termination message from Bash
wait "$SSH_PID" 2>/dev/null || true

echo -e "\nDeployment complete!"
