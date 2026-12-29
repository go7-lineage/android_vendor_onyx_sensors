{
  description = "Sensors HAL for Qualcomm Snapdragon Sensor Core";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      treefmt-nix,
      ...
    }:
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
            "llvm-tools"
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
      treefmt =
        pkgs:
        (treefmt-nix.lib.evalModule pkgs {
          projectRootFile = "flake.nix";
          programs = {
            rustfmt.enable = true;
            rustfmt.package = rust pkgs;
            nixfmt.enable = true;
            statix.enable = true;
            deadnix.enable = true;
            buf.enable = true;
            taplo.enable = true;
            prettier.enable = true;
            prettier.includes = [
              "*.md"
              "*.yml"
              "*.yaml"
            ];
            xmllint.enable = true;
            xmllint.package = pkgs.writeShellScriptBin "xmllint" ''
              XMLLINT_INDENT='    ' exec ${pkgs.libxml2.bin}/bin/xmllint "$@"
            '';
            typos.enable = true;
            typos.excludes = [ "*.lock" ];
          };
          settings.formatter.bpfmt = {
            command = "${bpfmt pkgs}/bin/bpfmt";
            options = [ "-w" ];
            includes = [ "*.bp" ];
          };
        }).config.build;
    in
    {
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [
            (rust pkgs)
            pkgs.cargo-fuzz
            pkgs.cargo-llvm-cov
          ];
        };
      });

      formatter = forAll (pkgs: (treefmt pkgs).wrapper);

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
                pkgs.buf
                pkgs.statix
                pkgs.cargo-fuzz
                pkgs.cargo-llvm-cov
              ];
              buildPhase = command;
              installPhase = "touch $out";
            };
        in
        {
          fmt = (treefmt pkgs).check self;
          clippy = check "clippy" "cargo clippy --locked --all-targets --workspace";
          clippy-android = check "clippy-android" "cargo clippy --locked --all-targets --target aarch64-linux-android";
          clippy-musl = check "clippy-musl" "cargo clippy --locked --all-targets --target aarch64-unknown-linux-musl";
          test = check "test" "cargo test --locked";
          doc = check "doc" "RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps --document-private-items";
          coverage = check "coverage" "cargo llvm-cov --locked --fail-under-lines 85";
          fuzz = check "fuzz" "for t in $(cargo fuzz list); do cargo fuzz run -s none $t -- -runs=1000000; done";
          statix = check "statix" "statix check";
          buf-lint = check "buf-lint" "HOME=$TMPDIR buf lint";
        }
      );
    };
}
