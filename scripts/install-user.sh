#!/bin/sh
set -eu

root_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)

cargo build --release --manifest-path "$root_dir/Cargo.toml"

mkdir -p "$HOME/bin"

install -m 755 "$root_dir/target/release/fastclipd" "$HOME/bin/fastclipd"
install -m 755 "$root_dir/target/release/fastclip-menu" "$HOME/bin/fastclip-menu"
install -m 755 "$root_dir/target/release/fastclip-hotkeyd" "$HOME/bin/fastclip-hotkeyd"
install -m 755 "$root_dir/target/release/fastclipctl" "$HOME/bin/fastclipctl"
install -m 755 "$root_dir/scripts/fastclip-start" "$HOME/bin/fastclip-start"
install -m 755 "$root_dir/scripts/session-keyboard-start" "$HOME/bin/session-keyboard-start"
install -m 755 "$root_dir/scripts/screenshot-crop" "$HOME/bin/screenshot-crop"

if [ ! -f "$HOME/.xprofile" ]; then
    cat > "$HOME/.xprofile" <<'EOF'
#!/bin/sh
[ -d "$HOME/bin" ] && export PATH="$HOME/bin:$PATH"
[ -x "$HOME/bin/session-keyboard-start" ] && "$HOME/bin/session-keyboard-start"
[ -x "$HOME/bin/fastclip-start" ] && "$HOME/bin/fastclip-start"
EOF
elif ! grep -Fq 'export PATH="$HOME/bin:$PATH"' "$HOME/.xprofile"; then
    printf '[ -d "$HOME/bin" ] && export PATH="$HOME/bin:$PATH"\n' | cat - "$HOME/.xprofile" > "$HOME/.xprofile.fastclip.tmp"
    mv "$HOME/.xprofile.fastclip.tmp" "$HOME/.xprofile"
elif ! grep -Fq 'session-keyboard-start' "$HOME/.xprofile"; then
    printf '[ -x "$HOME/bin/session-keyboard-start" ] && "$HOME/bin/session-keyboard-start"\n' | cat - "$HOME/.xprofile" > "$HOME/.xprofile.fastclip.tmp"
    mv "$HOME/.xprofile.fastclip.tmp" "$HOME/.xprofile"
elif ! grep -Fq 'fastclip-start' "$HOME/.xprofile"; then
    printf '\n[ -x "$HOME/bin/fastclip-start" ] && "$HOME/bin/fastclip-start"\n' >> "$HOME/.xprofile"
fi
