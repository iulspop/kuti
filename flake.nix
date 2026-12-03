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
          definitions = lib.mapAttrs (_: define: define pkgs) workspaces;
          workspaceTools = workspace: [ pkgs.git pkgs.bashInteractive rexServer ] ++ workspace.tools;
          launchers = lib.mapAttrs (name: workspace: pkgs.writeShellApplication {
            inherit name;
            runtimeInputs = workspaceTools workspace ++ [ pkgs.coreutils pkgs.util-linux ];
            text = ''
              workspace_name=${lib.escapeShellArg name}
              ${builtins.readFile ./lib/bootstrap.sh}
              ${lib.concatStringsSep "\n" (lib.mapAttrsToList (directory: origin:
                "ensure_checkout ${lib.escapeShellArgs [ directory origin ]}"
              ) workspace.repositories)}
              unset bootstrap_github_token
              flock -u 9
              exec 9>&-

              if [[ "''${1-}" == --bootstrap-only ]]; then
                exit 0
              fi
              if (( $# == 0 )); then
                exec ${pkgs.bashInteractive}/bin/bash --norc -i
              fi
              exec -- "$@"
            '';
          }) definitions;
        in {
          packages = launchers // { rex-server = rexServer; };
          apps = lib.mapAttrs (name: launcher: {
            type = "app";
            program = "${launcher}/bin/${name}";
          }) launchers;
          devShells = lib.mapAttrs (name: workspace: pkgs.mkShell {
            inherit name;
            packages = workspaceTools workspace;
          }) definitions;
        };
    in {
      apps = forEachSystem (system: (forSystem system).apps);
      devShells = forEachSystem (system: (forSystem system).devShells);
      packages = forEachSystem (system: (forSystem system).packages);
    };
}
