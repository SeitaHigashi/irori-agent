# Guest additions for the irori-agent plugin's dev VM (loaded via QSDEV_EXTRA_MODULES):
# the panel looks for bin/irori-agent in the plugin folder, then for irori-agent on PATH.
{ pkgs, ... }:
let
  cli = pkgs.rustPlatform.buildRustPackage {
    pname = "irori-agent";
    version = (builtins.fromTOML (builtins.readFile ./agent/Cargo.toml)).package.version;
    src = ./agent;
    # gotoku is a git dependency pinned by rev in Cargo.lock
    cargoLock = { lockFile = ./agent/Cargo.lock; allowBuiltinFetchGit = true; };
    nativeBuildInputs = [ pkgs.pkg-config ];
    buildInputs = [ pkgs.sqlite ];
    # run_shell's read-only sandbox for allow-listed commands
    IRORI_AGENT_BWRAP = "${pkgs.bubblewrap}/bin/bwrap";
    meta.mainProgram = "irori-agent";
  };
in
{
  environment.systemPackages = [ cli ];
}
