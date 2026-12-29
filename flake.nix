{
  description = "Chainmail - a minimal native email app (GTK4 + Rust)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      id = "io.github.michaelmassoni.Chainmail";
      libs = with pkgs; [ gtk4 libadwaita webkitgtk_6_0 glib-networking dconf gsettings-desktop-schemas ];
    in
    {
      packages.${system}.default = pkgs.rustPlatform.buildRustPackage {
        pname = "chainmail";
        version = (pkgs.lib.importTOML ./Cargo.toml).workspace.package.version;
        src = pkgs.lib.cleanSource ./.;
        cargoLock.lockFile = ./Cargo.lock;
        cargoBuildFlags = [ "-p" "chainmail" ];
        doCheck = false; # tests run in the dev shell
        nativeBuildInputs = with pkgs; [ pkg-config glib wrapGAppsHook4 ];
        # nixpkgs links these from the system instead of using the crates' bundled copies.
        buildInputs = libs ++ [ pkgs.aws-lc pkgs.sqlite ];
        postInstall = ''
          install -Dm644 desktop/data/symbolic/LICENSE-lucide $out/share/licenses/chainmail/LICENSE-lucide
          install -Dm644 desktop/data/${id}.desktop $out/share/applications/${id}.desktop
          install -Dm644 desktop/data/${id}.metainfo.xml $out/share/metainfo/${id}.metainfo.xml
          cp -r desktop/data/icons $out/share/icons
        '';
        meta = {
          description = "A minimal native email app";
          license = pkgs.lib.licenses.gpl3Plus;
          mainProgram = "chainmail";
          platforms = pkgs.lib.platforms.linux;
        };
      };

      # The Android app (android/). See docs/development.md.
      devShells.${system} = {
      android =
        let
          apkgs = import nixpkgs {
            inherit system;
            config = { allowUnfree = true; android_sdk.accept_license = true; };
          };
          buildTools = "37.0.0";
          sdk = (apkgs.androidenv.composeAndroidPackages {
            platformVersions = [ "37.2" ];
            buildToolsVersions = [ buildTools ];
            includeNDK = true;
            includeEmulator = false;
            includeSystemImages = false;
          }).androidsdk;
          home = "${sdk}/libexec/android-sdk";
        in
        pkgs.mkShell {
          nativeBuildInputs = with pkgs; [ rustup cargo-ndk jdk21 gradle_9 sdk ];
          ANDROID_HOME = home;
          ANDROID_SDK_ROOT = home;
          JAVA_HOME = pkgs.jdk21.home;
          # Gradle's own aapt2 is linked for other distros; use the SDK's.
          GRADLE_OPTS = "-Dorg.gradle.project.android.aapt2FromMavenOverride=${home}/build-tools/${buildTools}/aapt2";
          shellHook = ''
            export ANDROID_NDK_HOME=$(echo ${home}/ndk/*)
          '';
        };

      default = pkgs.mkShell {
        nativeBuildInputs = with pkgs; [ pkg-config cargo rustc clippy rustfmt wrapGAppsHook4 dovecot weston ];
        buildInputs = libs;
        shellHook = ''
          export XDG_DATA_DIRS=${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk4}/share/gsettings-schemas/${pkgs.gtk4.name}:$XDG_DATA_DIRS
        '';
      };
      };
    };
}
