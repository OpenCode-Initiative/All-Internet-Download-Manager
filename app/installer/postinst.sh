#!/bin/sh
# Registers the native host for all users (system folders read by Chrome, Edge,
# Chromium, Brave and Firefox). Snap or Flatpak browsers do not read these
# folders: there, each user runs `aidm-native-host install`.
# A failure here does not stop the installation.
/usr/bin/aidm-native-host install --system \
  || echo "aidm: could not register the native host; run as your user: aidm-native-host install"
exit 0
