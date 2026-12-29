{
  description = "Sensors HAL for Qualcomm Snapdragon Sensor Core";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { nixpkgs, rust-overlay, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAll =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );
      rust =
        pkgs:
        pkgs.rust-bin.stable."1.93.1".minimal.override {
          extensions = [
            "clippy"
            "rustfmt"
          ];
          targets = [
            "aarch64-linux-android"
            "aarch64-unknown-linux-musl"
          ];
        };
      bpfmt =
        pkgs:
        pkgs.buildGoModule {
          pname = "bpfmt";
          version = "android-17.0.0_r1";
          src = pkgs.fetchgit {
            url = "https://android.googlesource.com/platform/build/blueprint";
            rev = "7f2058de8155b05ea3c3f8317d33bfe732cacf8b";
            hash = "sha256-NgJfUOpybsBLGeArDPXxsJZj8DXecrMSoLdTEWT+h+8=";
          };
          postPatch = ''
            rm go.work
            sed -i '/^require (/,/^)/d' go.mod
          '';
          subPackages = [ "bpfmt" ];
          vendorHash = null;
        };
    in
    {
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [ (rust pkgs) ];
        };
      });

      formatter = forAll (
        pkgs:
        pkgs.writeShellApplication {
          name = "fmt";
          runtimeInputs = [
            (rust pkgs)
            pkgs.nixfmt
            pkgs.buf
            pkgs.taplo
            pkgs.prettier
            pkgs.libxml2
            (bpfmt pkgs)
            pkgs.typos
            pkgs.statix
            pkgs.deadnix
          ];
          text = ''
            typos -w --exclude '*.lock' . .github
            statix fix
            deadnix --edit
            cargo fmt
            rustfmt --edition 2024 hal/src/main.rs
            nixfmt flake.nix
            buf format -w ssc-proto/proto
            taplo fmt Cargo.toml ./*/Cargo.toml clippy.toml rustfmt.toml
            prettier --write '**/*.{md,yml,yaml}'
            find . -name '*.xml' ! -path './target/*' ! -path './.git/*' -exec env XMLLINT_INDENT='    ' xmllint --format --output {} {} \;
            find . -name '*.bp' ! -path './target/*' ! -path './.git/*' -exec bpfmt -w {} +
          '';
        }
      );

      checks = forAll (
        pkgs:
        let
          toolchain = rust pkgs;
          rustPlatform = pkgs.makeRustPlatform {
            cargo = toolchain;
            rustc = toolchain;
          };
          check =
            name: command:
            pkgs.stdenv.mkDerivation {
              name = "sensors-${name}";
              src = ./.;
              cargoDeps = rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
              nativeBuildInputs = [
                toolchain
                rustPlatform.cargoSetupHook
                pkgs.nixfmt
                pkgs.buf
                pkgs.taplo
                pkgs.prettier
                pkgs.libxml2
                (bpfmt pkgs)
                pkgs.typos
                pkgs.statix
                pkgs.deadnix
              ];
              buildPhase = command;
              installPhase = "touch $out";
            };
        in
        {
          fmt = check "fmt" "cargo fmt --check";
          fmt-hal = check "fmt-hal" "rustfmt --check --edition 2024 hal/src/main.rs";
          fmt-nix = check "fmt-nix" "nixfmt --check flake.nix";
          fmt-proto = check "fmt-proto" "HOME=$TMPDIR buf format -d --exit-code ssc-proto/proto";
          fmt-toml = check "fmt-toml" "taplo fmt --check --diff Cargo.toml ./*/Cargo.toml clippy.toml rustfmt.toml";
          fmt-md = check "fmt-md" "prettier --check '**/*.md'";
          fmt-yaml = check "fmt-yaml" "prettier --check '**/*.{yml,yaml}'";
          fmt-xml = check "fmt-xml" "for f in $(find . -name '*.xml'); do XMLLINT_INDENT='    ' xmllint --format $f | diff -u $f -; done";
          fmt-bp = check "fmt-bp" "bpfmt -d . && test -z \"$(bpfmt -l .)\"";
          clippy = check "clippy" "cargo clippy --locked --all-targets";
          clippy-android = check "clippy-android" "cargo clippy --locked --all-targets --target aarch64-linux-android";
          clippy-musl = check "clippy-musl" "cargo clippy --locked --all-targets --target aarch64-unknown-linux-musl";
          test = check "test" "cargo test --locked";
          typos = check "typos" "typos --exclude '*.lock' . .github";
          statix = check "statix" "statix check";
          deadnix = check "deadnix" "deadnix --fail";
          buf-lint = check "buf-lint" "HOME=$TMPDIR buf lint";
        }
      );
    };
}
