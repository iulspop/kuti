{
  description = "Portable Kuti workspaces";

  inputs = {
    nixpkgs.url = "https://channels.nixos.org/nixos-26.11/nixexprs.tar.zst";
    rex = {
      url = "https://pkgs.superlogical.com/rex/nix/preview.tar.gz";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { nixpkgs, rex, ... }:
    let
      lib = nixpkgs.lib;
      systems = [ "aarch64-linux" "x86_64-linux" ];
      forEachSystem = lib.genAttrs systems;
      workspaceFiles = if builtins.pathExists ./workspaces then
        lib.filterAttrs (file: type: type == "regular" && lib.hasSuffix ".nix" file)
          (builtins.readDir ./workspaces)
        else {};
      workspaces = lib.mapAttrs' (file: _: lib.nameValuePair
        (lib.removeSuffix ".nix" file)
        (import (./workspaces + "/${file}"))) workspaceFiles;

      forSystem = system:
        let
          pkgs = import nixpkgs {
            inherit system;
            config.allowUnfreePredicate = package: lib.getName package == "claude-code";
          };
          rexServer = rex.packages.${system}.default;
          rexTools = pkgs.symlinkJoin { name = "kuti-rex"; paths = [ rexServer pkgs.jq ]; };
          kutiSecret = pkgs.writeShellApplication {
            name = "kuti-secret";
            runtimeInputs = [ pkgs.curl pkgs.jq ];
            text = builtins.readFile ./lib/infisical.sh;
          };
          kutiSystemService = pkgs.writeShellApplication {
            name = "kuti-system-service";
            runtimeInputs = [ pkgs.coreutils ];
            text = builtins.readFile ./lib/system-service.sh;
          };
          guestGh = pkgs.writeShellApplication {
            name = "gh";
            runtimeInputs = [ kutiSecret ];
            text = ''
              GH_TOKEN=$(kuti-secret "$KUTI_GH_SECRET_REF")
              export GH_TOKEN
              exec ${pkgs.gh}/bin/gh "$@"
            '';
          };
          definitions = lib.mapAttrs (_: define: define pkgs) workspaces;
          claudeFor = name: claude:
            let
              mcpConfig = pkgs.writeText "${name}-claude-mcp.json" (builtins.toJSON {
                inherit (claude) mcpServers;
              });
              secretExports = lib.mapAttrsToList (variable: reference:
                assert builtins.match "[A-Z_][A-Z0-9_]*" variable != null;
                ''
                  value=$(kuti-secret ${lib.escapeShellArg reference})
                  export ${variable}="$value"
                  unset value
                '') (claude.secrets or {});
            in pkgs.writeShellApplication {
              name = "claude";
              runtimeInputs = [ kutiSecret ];
              text = ''
                claude=${(claude.package or pkgs.claude-code)}/bin/claude
                case "''${1-}" in
                  agents|attach|auth|auto-mode|doctor|gateway|import|install|logs|mcp|plugin|plugins|purge|respawn|rm|setup-token|stop|kill|ultrareview|update|upgrade|-h|--help|-v|--version)
                    exec "$claude" "$@" ;;
                esac
                args_before_separator=0
                for arg in "$@"; do
                  case "$arg" in
                    --mcp-config|--mcp-config=*|--strict-mcp-config|--safe-mode)
                      exec "$claude" "$@" ;;
                    --) break ;;
                  esac
                  args_before_separator=$((args_before_separator + 1))
                done
                ${lib.optionalString (secretExports != []) ''
                  if [[ -z "''${KUTI_INFISICAL_CONFIG-}" ]]; then
                    exec "$claude" "$@"
                  fi
                  ${lib.concatStringsSep "\n" secretExports}
                ''}
                exec "$claude" "''${@:1:args_before_separator}" --mcp-config ${mcpConfig} \
                  "''${@:args_before_separator+1}"
              '';
            };
          workspaceTools = name: workspace:
            lib.optional (workspace ? claude) (claudeFor name workspace.claude)
            ++ [ pkgs.git pkgs.bashInteractive rexServer ] ++ workspace.tools;
          workspaceEnvironment = workspace:
            lib.mapAttrs (variable: value:
              assert builtins.match "[A-Z_][A-Z0-9_]*" variable != null;
              toString value
            ) (workspace.environment or {});
          launchers = lib.mapAttrs (name: workspace: let
            repositories = builtins.attrNames workspace.repositories;
            count = toString (builtins.length repositories);
            checkoutCommands = lib.imap1 (index: directory:
              "ensure_checkout ${lib.escapeShellArgs [
                directory workspace.repositories.${directory} (toString index) count
              ]}"
            ) repositories;
          in pkgs.writeShellApplication {
            inherit name;
            runtimeInputs = workspaceTools name workspace ++ [ pkgs.coreutils pkgs.util-linux pkgs.jq kutiSecret ]
              ++ lib.optional (workspace ? setup) kutiSystemService;
            text = ''
              workspace_name=${lib.escapeShellArg name}
              ${builtins.readFile ./lib/bootstrap.sh}
              ${lib.concatStringsSep "\n" checkoutCommands}
              if [[ "''${1-}" == --reconcile ]]; then
                desired_checkouts=(${lib.escapeShellArgs repositories})
                reconcile_removed "''${desired_checkouts[@]}"
              fi
              unset bootstrap_github_token
              flock -u 9
              exec 9>&-

              ${lib.concatStringsSep "\n" (lib.mapAttrsToList (variable: value:
                "export ${variable}=${lib.escapeShellArg value}"
              ) (workspaceEnvironment workspace))}
              ${lib.optionalString (workspace ? setup) ''
                setup_dir="''${XDG_DATA_HOME:-$HOME/.local/share}/kuti"
                mkdir -p -- "$setup_dir"
                (
                  flock -x 7
                  export KUTI_SERVICE_PREFIX=kuti-${lib.escapeShellArg (lib.toLower name)}
                  ${workspace.setup}
                ) 7>>"$setup_dir/setup.lock"
              ''}
              if [[ "''${1-}" == --bootstrap-only || "''${1-}" == --reconcile ]]; then
                exit 0
              fi
              if [[ -n "''${KUTI_INFISICAL_CONFIG-}" ]]; then
                while IFS= read -r -d "" variable && IFS= read -r -d "" reference; do
                  value=$(kuti-secret "$reference")
                  export "$variable=$value"
                  unset value
                done < <(jq -j '.developmentSecrets | to_entries[] | .key,"\u0000",.value,"\u0000"' "$KUTI_INFISICAL_CONFIG")
              fi
              if [[ -n "''${KUTI_GH_SECRET_REF-}" && -z "''${GH_TOKEN-}" ]]; then
                export PATH=${guestGh}/bin:"$PATH"
              fi
              if (( $# == 0 )); then
                exec ${pkgs.bashInteractive}/bin/bash --norc -i
              fi
              exec -- "$@"
            '';
          }) definitions;
        in {
          packages = launchers // {
            rex-server = rexServer;
            kuti-rex = rexTools;
            kuti-rsync = pkgs.rsync;
          };
          apps = lib.mapAttrs (name: launcher: {
            type = "app";
            program = "${launcher}/bin/${name}";
          }) launchers;
          devShells = lib.mapAttrs (name: workspace: pkgs.mkShell {
            inherit name;
            packages = workspaceTools name workspace;
            env = workspaceEnvironment workspace;
          }) definitions;
        };
    in {
      apps = forEachSystem (system: (forSystem system).apps);
      devShells = forEachSystem (system: (forSystem system).devShells);
      packages = forEachSystem (system: (forSystem system).packages);
    };
}
