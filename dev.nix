# Development helpers for this plugin's flake.nix:
# - qsdev: run irori's qsdev with this checkout mounted at ~/.config/irori/plugins/<id>
# - plugin-lint: irori's plugin check (ci/components.py) + qmllint syntax check
# - shell: devShell with Qt's QML tools, python3 (mock APIs), jq and the helpers above
{ pkgs, irori, id, extraPackages ? [ ] }:
let
  findRoot = ''
    root="''${IRORI_PLUGIN_DIR:-$PWD}"
    while [ ! -f "$root/plugin.json" ] && [ "$root" != "/" ]; do root=$(dirname "$root"); done
    if [ ! -f "$root/plugin.json" ]; then
      echo "${id}: run from this plugin's checkout (or set IRORI_PLUGIN_DIR)" >&2
      exit 1
    fi
  '';
  # The irori checkout to use: IRORI_FLAKE / QSDEV_FLAKE, a checkout near this repo, or the flake input.
  findIrori = ''
    irori="''${IRORI_FLAKE:-''${QSDEV_FLAKE:-}}"
    if [ -z "$irori" ]; then
      for d in "$root/../irori" "$root/../../irori" "''${HOME:-}/Workshop/irori" "''${HOME:-}/src/irori"; do
        if [ -f "$d/qs-dev.nix" ] && [ -f "$d/flake.nix" ]; then irori="$d"; break; fi
      done
    fi
    if [ -z "$irori" ] && [ -f "${irori.outPath}/qs-dev.nix" ]; then irori="${irori.outPath}"; fi
  '';
  qsdev = pkgs.writeShellScriptBin "qsdev" ''
    set -euo pipefail
    ${findRoot}
    ${findIrori}
    if [ -z "$irori" ] || [ ! -f "$irori/qs-dev.nix" ] || [ ! -f "$irori/flake.nix" ]; then
      echo "qsdev: no irori checkout with qs-dev.nix found; set IRORI_FLAKE" >&2
      exit 1
    fi
    export QSDEV_FLAKE="$irori"
    export QSDEV_PLUGINS="${id}=$root''${QSDEV_PLUGINS:+:$QSDEV_PLUGINS}"
    if [ -f "$root/dev-vm.nix" ]; then
      export QSDEV_EXTRA_MODULES="$root/dev-vm.nix''${QSDEV_EXTRA_MODULES:+:$QSDEV_EXTRA_MODULES}"
    fi
    exec nix run "$irori#qsdev" -- "$@"
  '';
  lint = pkgs.writeShellApplication {
    name = "plugin-lint";
    runtimeInputs = [ pkgs.python3 pkgs.jq pkgs.git pkgs.qt6.qtdeclarative pkgs.coreutils pkgs.findutils ];
    text = ''
      set -euo pipefail
      ${findRoot}
      ${findIrori}
      status=0
      if [ -n "$irori" ] && [ -f "$irori/ci/components.py" ]; then
        (cd "$root" && python3 "$irori/ci/components.py" --plugin .) || status=$?
      else
        echo "plugin-lint: irori ci/components.py not found (set IRORI_FLAKE)" >&2
        status=1
      fi
      cd "$root"
      files=()
      if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
        mapfile -t files < <(git ls-files --cached --others --exclude-standard '*.qml')
      else
        mapfile -t files < <(find . -name '*.qml' -not -path './.git/*')
      fi
      if [ "''${#files[@]}" -gt 0 ]; then
        tmp=$(mktemp -d)
        trap 'rm -rf "$tmp"' EXIT
        # qmllint syntax errors only, as in the plugin CI (tools' QML is loaded at call time).
        qmllint --json "$tmp/lint.json" "''${files[@]}" >/dev/null 2>&1 || true
        jq -r '.files[] | .filename as $f | .warnings[] | select(.type == "critical") | "Error: \($f):\(.line): \(.message)"' "$tmp/lint.json" > "$tmp/errors.txt"
        cat "$tmp/errors.txt"
        [ ! -s "$tmp/errors.txt" ] || status=1
      fi
      exit "$status"
    '';
  };
  shell = pkgs.mkShell {
    name = "${id}-dev";
    packages = [ pkgs.qt6.qtdeclarative pkgs.python3 pkgs.jq pkgs.git qsdev lint ] ++ extraPackages;
    shellHook = ''
      _irori_root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
      if [ -f "$_irori_root/plugin.json" ]; then export IRORI_PLUGIN_DIR="$_irori_root"; fi
      unset _irori_root
      echo "${id} dev shell (irori plugin)"
      echo "  qsdev up             # boot the VM with this checkout at ~/.config/irori/plugins/${id}"
      echo "  qsdev enable ${id}   # switch the plugin on (first boot / fresh guest disk)"
      echo "  qsdev reload         # after editing QML (9p does not forward inotify)"
      echo "  qsdev log [n] | shot [path] | click x y | ipc ..."
      echo "  plugin-lint          # irori's plugin components check + qmllint syntax check"
    '';
  };
in
{ inherit qsdev lint shell; }
