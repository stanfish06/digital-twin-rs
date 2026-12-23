{
  description = "digital-twin-rs development environment";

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
      # Linux runs the GPU checks (Vulkan, Chromium); macOS builds and runs the GPU-free targets.
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
      forAllSystems =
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
    in
    {
      devShells = forAllSystems (
        pkgs:
        let
          lib = pkgs.lib;
          linux = pkgs.stdenv.isLinux;

          # Toolchain version and targets come from rust-toolchain.toml.
          rust = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;

          # Libraries that wgpu and winit load at run time with dlopen (Linux only).
          runtimeLibs = with pkgs; [
            vulkan-loader
            wayland
            libxkbcommon
            (pkgs.libx11 or pkgs.xorg.libX11)
            (pkgs.libxcursor or pkgs.xorg.libXcursor)
            (pkgs.libxi or pkgs.xorg.libXi)
            (pkgs.libxrandr or pkgs.xorg.libXrandr)
          ];

          # wasm-bindgen CLI matching the wasm-bindgen crate in Cargo.lock; the versions must be equal.
          wasm-bindgen-cli = pkgs.buildWasmBindgenCli rec {
            src = pkgs.fetchCrate {
              pname = "wasm-bindgen-cli";
              version = "0.2.130";
              hash = "sha256-9Og1O/6/VC3sc5hBjoIWBErmLW2UHGMsTQO+6+m/dng=";
            };
            cargoDeps = pkgs.rustPlatform.fetchCargoVendor {
              inherit src;
              inherit (src) pname version;
              hash = "sha256-j81sUf1m5yXU4FJfGj7GV+hdqVCV8mRmNb0QIsMCjqw=";
            };
          };

          # The browser for the automated checks, with WebGPU. On Linux: nix Chromium on the Vulkan
          # backend; Chrome enables WebGPU there by default only for Intel Gen12+ and NVIDIA, so AMD
          # needs the blocklist override. On macOS: the installed Google Chrome on Metal, or the
          # executable in $DT_CHROMIUM (nixpkgs has no Chromium for macOS).
          # Profile directory: $DT_BROWSER_PROFILE, default target/browser-profile in the repo.
          dt-browser = pkgs.writeShellScriptBin "dt-browser" (
            ''
              profile="''${DT_BROWSER_PROFILE:-$PWD/target/browser-profile}"
              mkdir -p "$profile"
            ''
            + (
              if linux then
                ''
                  exec ${pkgs.chromium}/bin/chromium \
                    --user-data-dir="$profile" \
                    --no-first-run --no-default-browser-check \
                    --enable-unsafe-webgpu \
                    --ignore-gpu-blocklist \
                    --enable-features=Vulkan \
                    --use-angle=vulkan \
                    --ozone-platform-hint=auto \
                    "$@"
                ''
              else
                ''
                  exec "''${DT_CHROMIUM:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}" \
                    --user-data-dir="$profile" \
                    --no-first-run --no-default-browser-check \
                    --enable-unsafe-webgpu \
                    "$@"
                ''
            )
          );
        in
        {
          default = pkgs.mkShell (
            {
              packages = [
                rust
                pkgs.pkg-config
                pkgs.gnumake
                pkgs.jq
                pkgs.deno
                pkgs.lefthook
                wasm-bindgen-cli
                dt-browser
              ]
              ++ lib.optionals linux [
                pkgs.vulkan-tools
                pkgs.vulkan-validation-layers
                pkgs.chromium
              ];

              # pkg-config metadata for crates that link at build time (Bevy's wayland-sys).
              buildInputs = lib.optionals linux [
                pkgs.wayland
                pkgs.libxkbcommon
              ];
            }
            // lib.optionalAttrs linux {
              LD_LIBRARY_PATH = lib.makeLibraryPath runtimeLibs;

              shellHook = ''
                # Pin Vulkan to the AMD driver (radv) when the NixOS driver path has it, so wgpu
                # does not pick the llvmpipe software device.
                radv=/run/opengl-driver/share/vulkan/icd.d/radeon_icd.x86_64.json
                if [ -z "''${VK_DRIVER_FILES:-}" ] && [ -f "$radv" ]; then
                  export VK_DRIVER_FILES="$radv"
                fi
              '';
            }
          );
        }
      );
    };
}
