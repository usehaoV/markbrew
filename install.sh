#!/bin/sh
set -eu

REPO="usehaoV/markbrew"
BIN_NAME="markbrew"
VARIANT="${MARKBREW_VARIANT:-default}"
VERSION="${MARKBREW_VERSION:-latest}"

log() {
    printf '%s\n' "$*" >&2
}

die() {
    log "error: $*"
    exit 1
}

need_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "missing required command: $1"
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"

    case "$os" in
        Linux)
            case "$arch" in
                x86_64|amd64)
                    # Prefer static musl binary for maximum distro portability.
                    printf '%s\n' "x86_64-unknown-linux-musl"
                    ;;
                aarch64|arm64)
                    printf '%s\n' "aarch64-unknown-linux-gnu"
                    ;;
                *)
                    die "unsupported Linux architecture: $arch"
                    ;;
            esac
            ;;
        Darwin)
            case "$arch" in
                arm64|aarch64)
                    printf '%s\n' "aarch64-apple-darwin"
                    ;;
                x86_64|amd64)
                    printf '%s\n' "x86_64-apple-darwin"
                    ;;
                *)
                    die "unsupported macOS architecture: $arch"
                    ;;
            esac
            ;;
        *)
            die "unsupported OS: $os (on Windows, use install.ps1)"
            ;;
    esac
}

resolve_version() {
    if [ "$VERSION" != "latest" ]; then
        case "$VERSION" in
            v*) printf '%s\n' "$VERSION" ;;
            *)  printf 'v%s\n' "$VERSION" ;;
        esac
        return
    fi

    latest_url="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
    tag="${latest_url##*/}"
    [ -n "$tag" ] && [ "$tag" != "latest" ] || die "failed to resolve latest release tag from GitHub"
    printf '%s\n' "$tag"
}

verify_sha256() {
    archive_path="$1"
    archive_name="$2"
    sums_path="$3"

    expected="$(awk -v name="$archive_name" '$2 == name || $2 == "*"name { print $1; exit }' "$sums_path")"
    [ -n "$expected" ] || die "checksum entry not found for $archive_name in SHA256SUMS.txt"

    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$archive_path" | awk '{ print $1 }')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$archive_path" | awk '{ print $1 }')"
    else
        die "missing checksum tool (need sha256sum or shasum)"
    fi

    [ "$expected" = "$actual" ] || die "SHA-256 mismatch for $archive_name (expected $expected, got $actual)"
}

main() {
    need_cmd curl
    need_cmd tar
    need_cmd awk
    need_cmd uname

    case "$VARIANT" in
        default) prefix="markbrew" ;;
        slim)    prefix="markbrew-slim" ;;
        *)       die "invalid MARKBREW_VARIANT: $VARIANT (expected 'default' or 'slim')" ;;
    esac

    target="$(detect_target)"
    tag="$(resolve_version)"
    archive_name="${prefix}-${tag}-${target}.tar.gz"
    base_url="https://github.com/${REPO}/releases/download/${tag}"

    install_dir="${MARKBREW_INSTALL_DIR:-${HOME}/.local/bin}"
    tmp_dir="$(mktemp -d)"
    trap 'rm -rf "$tmp_dir"' EXIT INT TERM

    log "Downloading ${archive_name}..."
    curl -fsSL "${base_url}/${archive_name}" -o "${tmp_dir}/${archive_name}"
    curl -fsSL "${base_url}/SHA256SUMS.txt" -o "${tmp_dir}/SHA256SUMS.txt"

    log "Verifying SHA-256 checksum..."
    verify_sha256 "${tmp_dir}/${archive_name}" "$archive_name" "${tmp_dir}/SHA256SUMS.txt"

    mkdir -p "${tmp_dir}/extract"
    tar -xzf "${tmp_dir}/${archive_name}" -C "${tmp_dir}/extract"
    [ -f "${tmp_dir}/extract/${BIN_NAME}" ] || die "binary ${BIN_NAME} not found inside archive"

    mkdir -p "$install_dir"
    cp "${tmp_dir}/extract/${BIN_NAME}" "${install_dir}/${BIN_NAME}"
    chmod +x "${install_dir}/${BIN_NAME}"

    log "Installed ${BIN_NAME} ${tag} (${VARIANT}, ${target}) to ${install_dir}/${BIN_NAME}"
    case ":${PATH}:" in
        *":${install_dir}:"*) ;;
        *) log "Note: add ${install_dir} to your PATH to run '${BIN_NAME}' directly." ;;
    esac
}

main "$@"
