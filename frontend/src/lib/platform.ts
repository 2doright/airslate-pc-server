/**
 * macOS keeps native traffic lights over an overlay title bar; Windows and Linux windows are
 * undecorated and draw their own controls (see `create_main_window` in the Rust shell).
 */
export const IS_MACOS = /Macintosh|Mac OS X/.test(navigator.userAgent);
