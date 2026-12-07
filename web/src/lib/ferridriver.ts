/**
 * The ferridriver release this ferricheck is built against. Cargo.toml pins
 * it for the server and the images; the web image builds from web/ alone and
 * cannot read it there, so it is written here as well.
 */
export const FERRIDRIVER_VERSION = "0.9.0";

/** Installs that release's CLI into ~/.local/bin on a Linux CI runner, from its release assets. */
export const FERRIDRIVER_INSTALL = `mkdir -p "$HOME/.local/bin" && curl -fsSL https://github.com/salamaashoush/ferridriver/releases/download/v${FERRIDRIVER_VERSION}/ferridriver-${FERRIDRIVER_VERSION}-$(uname -m)-unknown-linux-musl.tar.gz | tar -xz -C "$HOME/.local/bin" ferridriver`;
