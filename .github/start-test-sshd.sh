#!/usr/bin/env bash
# Starts two throwaway OpenSSH servers on 127.0.0.1 for the live tests and
# prints the variables they read, one NAME=value per line:
#
#   2222  trusts a key          AZALEA_SFTP_TEST, AZALEA_DOCKER_TEST
#   2223  trusts only a CA      AZALEA_CERT_TEST
#
# Run as the user the tests sign in as. Needs openssh-server.
set -euo pipefail

dir=$(mktemp -d)
me=$(id -un)
sftp=/usr/lib/openssh/sftp-server
[ -x "$sftp" ] || sftp=/usr/libexec/openssh/sftp-server
sudo mkdir -p /run/sshd

for key in host user ca; do
  ssh-keygen -q -t ed25519 -N '' -f "$dir/$key"
done
cp "$dir/user.pub" "$dir/authorized_keys"
ssh-keygen -q -s "$dir/ca" -I good -n "$me" -V +1h "$dir/user.pub"
mv "$dir/user-cert.pub" "$dir/good-cert.pub"
ssh-keygen -q -s "$dir/ca" -I wrong -n someone-else -V +1h "$dir/user.pub"
mv "$dir/user-cert.pub" "$dir/wrong-cert.pub"

start() {
  local port=$1
  shift
  {
    printf '%s\n' \
      "Port $port" \
      "ListenAddress 127.0.0.1" \
      "HostKey $dir/host" \
      "PidFile $dir/sshd-$port.pid" \
      "PasswordAuthentication no" \
      "KbdInteractiveAuthentication no" \
      "UsePAM yes" \
      "StrictModes no" \
      "Subsystem sftp $sftp" \
      "$@"
  } > "$dir/sshd-$port.conf"
  sudo /usr/sbin/sshd -f "$dir/sshd-$port.conf" -E "$dir/sshd-$port.log"
}
start 2222 "AuthorizedKeysFile $dir/authorized_keys"
start 2223 "AuthorizedKeysFile none" "TrustedUserCAKeys $dir/ca.pub"

for port in 2222 2223; do
  for _ in $(seq 50); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then continue 2; fi
    sleep 0.1
  done
  echo "sshd on port $port did not start" >&2
  sudo cat "$dir/sshd-$port.log" >&2
  exit 1
done

echo "AZALEA_SFTP_TEST=127.0.0.1:2222:$me:$dir/user"
echo "AZALEA_DOCKER_TEST=127.0.0.1:2222:$me:$dir/user"
echo "AZALEA_CERT_TEST=127.0.0.1:2223:$me:$dir/user:$dir/good-cert.pub:$dir/wrong-cert.pub"
