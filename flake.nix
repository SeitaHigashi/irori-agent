{
  description = "irori-agent: an AI agent panel for irori (OpenAI-compatible, local LLM first)";

  inputs.irori.url = "github:SeitaHigashi/irori";
  inputs.nixpkgs.follows = "irori/nixpkgs";

  outputs = { self, irori, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      id = "ai";
      dev = pkgs: import ./dev.nix {
        inherit pkgs irori id;
        extraPackages = with pkgs; [ cargo rustc clippy rustfmt nodejs pkg-config sqlite bubblewrap ];
      };
      cli = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "irori-agent";
        version = (builtins.fromTOML (builtins.readFile ./agent/Cargo.toml)).package.version;
        src = ./agent;
        # gotoku is a git dependency pinned by rev in Cargo.lock
        cargoLock = { lockFile = ./agent/Cargo.lock; allowBuiltinFetchGit = true; };
        # rusqlite asks for its bundled SQLite, but a nixpkgs that sets LIBSQLITE3_SYS_USE_PKG_CONFIG
        # links the system one instead (seita-thinkpad: "cannot find -lsqlite3"): provide it either way.
        nativeBuildInputs = [ pkgs.pkg-config ];
        buildInputs = [ pkgs.sqlite ];
        # run_shell's read-only sandbox for allow-listed commands
        IRORI_AGENT_BWRAP = "${pkgs.bubblewrap}/bin/bwrap";
        meta.mainProgram = "irori-agent";
      };
    in {
      # home-manager (with irori.homeManagerModules.default):
      #   programs.irori.plugins = [ irori-agent.packages.${pkgs.system}.default ];
      # The panel runs bin/irori-agent from the plugin folder; grim, secret-tool (libsecret),
      # wl-clipboard and hyprctl come from the desktop (irori needs them already).
      packages = forAll (pkgs: rec {
        cli-bin = cli pkgs;
        default = irori.lib.mkPlugin {
          inherit pkgs;
          inherit id;
          src = pkgs.runCommandLocal "irori-ai-src" { } ''
            mkdir -p $out/bin
            cp ${./plugin.json} $out/plugin.json
            for f in State Chat Panel History Stage Settings Widget ProjectInfo; do cp ${self}/$f.qml $out/$f.qml; done
            cp ${self}/Fences.js $out/Fences.js
            cp ${self}/Tags.js $out/Tags.js
            ln -s ${cli-bin}/bin/irori-agent $out/bin/irori-agent
            # written here, not built in: a new revision must not rebuild the Rust program
            echo ${self.rev or self.dirtyRev or "unknown"} > $out/bin/rev
          '';
        };
        qsdev = (dev pkgs).qsdev;
      });
      apps = forAll (pkgs: {
        qsdev = { type = "app"; program = "${(dev pkgs).qsdev}/bin/qsdev"; };
      });
      # `nix develop`: QML tools, Rust + node test tools, `qsdev` (dev VM with this plugin mounted), plugin-lint.
      devShells = forAll (pkgs: { default = (dev pkgs).shell; });
      checks = forAll (pkgs: { cli = self.packages.${pkgs.system}.cli-bin; });
    };
}
