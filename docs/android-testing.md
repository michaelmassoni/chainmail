# Testing the Android app

The emulator and a pretend mail server, both local, so nothing touches real mail. None of this is in
the repository: keep it in a temporary folder. Settings below are ones that worked on 2026-12-29.

## Emulator

`flake.nix` leaves it out because it's large. Build it with `androidenv.composeAndroidPackages`:
`includeEmulator`, `includeSystemImages`, platform `36`, type `google_apis`, ABI `x86_64`. That image
allows `adb root`, which the certificate step needs. Use a device of 1080 × 2280 with 3 GB of memory.

    emulator -avd t -port 5590 -no-window -no-audio -no-boot-anim -no-snapshot -gpu swiftshader_indirect

Set `ANDROID_USER_HOME` and `ANDROID_AVD_HOME` to the temporary folder, and always pass
`-s emulator-5590` to `adb`, so a real phone that's plugged in is left alone.

## Mail server

- Dovecot from the dev shell (`dovecot -F -c FILE`) with a Maildir, a static password and TLS on port
  10993. `core/tests/dovecot.rs` has a working configuration to start from.
- A small SMTP server on 10465 that writes each message to a file. Have it refuse one address and drop
  the connection after the data for another, to test refusals and "may have been sent".
- The phone reaches the computer at `10.0.2.2`. To use the
  usual ports, redirect them on the emulator: `iptables -t nat -A OUTPUT -d 10.0.2.2 -p tcp --dport 993 -j DNAT
  --to-destination 10.0.2.2:10993`, and the same for 465.
- Its certificate needs `10.0.2.2` as a subject alternative name and a revocation list address.
- Trust its authority after every start: copy the system certificates and yours (named by its OpenSSL
  subject hash, `.0`) to a tmpfs on `/system/etc/security/cacerts`, bind that over
  `/apex/com.android.conscrypt/cacerts` in the mount namespaces of process 1 and both zygotes, then
  unmount the first.
- Put mail straight into the Maildir's `new/`. A folder made by hand needs mode 700, or Dovecot refuses
  to move others into it.

## Driving it

- `uiautomator dump` gives each label's position, and `input tap` presses it. A dialog's title can match
  the same word as its button, so match whole labels and take the last.
- A long press is `input swipe X Y X Y 900`.
- `kill -9` the process as root to test that a notification's buttons work without the app.
  `am force-stop` removes its notifications too.
- Undo lasts five seconds, and a dump takes two or three, so tap Undo by position.
- Finish with `logcat -d | grep "FATAL EXCEPTION"`.
- Stop the emulator before the desktop's display tests, which are sensitive to a busy computer.
