{ nixpkgs, module, system ? "x86_64-linux" }:
let
  pkgs = nixpkgs.legacyPackages.${system};

  mkConfig = extra: (nixpkgs.lib.nixosSystem {
    inherit system;
    modules = [ module ({ lib, ... }: {
      # Matches the nixpkgs pinned in this flake (its .version is 26.11).
      system.stateVersion = "26.11";
      services.llm-gateway = {
        enable = true;
        package = pkgs.hello; # lightweight stand-in for the real gw binary
        apiKeyFile = "/run/secrets/gateway";
      } // extra;
    }) ];
  }).config;

  c = mkConfig {
    settings = {
      default_provider = "anthropic";
      models.anthropic = [ "claude-sonnet-4-6" ];
    };
  };
  invalid = mkConfig { apiKeyFile = "/nix/store/unsafe-key"; };
  badDir = mkConfig { stateDir = "not/a/single/name"; };
  dotDir = mkConfig { stateDir = ".."; };
  settingsKey = mkConfig { settings.api_key_file = "/run/secrets/other"; };
  service = c.systemd.services.llm-gateway;

  checks = [
    (service.serviceConfig.User == "llm-gateway")
    (service.serviceConfig.StateDirectory == "llm-gateway")
    (service.serviceConfig.StateDirectoryMode == "0700")
    (service.serviceConfig.LoadCredential == "api-key:/run/secrets/gateway")
    c.users.users.llm-gateway.isSystemUser
    # Force the unit body so a broken reference fails here, not on deploy.
    (service.environment.HOME == "/var/lib/llm-gateway")
    (service.serviceConfig.ReadWritePaths == [ "/var/lib/llm-gateway" ])
    (nixpkgs.lib.hasInfix "gw-start" service.serviceConfig.ExecStart)
    # The start script passes the systemd credential directly without copying it to disk,
    # and the rendered config must be valid TOML with merged settings.
    (let
      script = builtins.readFile service.serviceConfig.ExecStart;
      path = builtins.head (builtins.match ".*--config ([^ \n]+).*" script);
      cfgToml = builtins.fromTOML (builtins.readFile path);
    in nixpkgs.lib.hasInfix ''--api-key-file "$CREDENTIALS_DIRECTORY/api-key"'' script
      && !(nixpkgs.lib.hasInfix "$state/api-key" script)
      && cfgToml.state_dir == "/var/lib/llm-gateway"
      && cfgToml.api_key_file == "/run/credentials/llm-gateway.service/api-key"
      && cfgToml.default_provider == "anthropic"
      && cfgToml.models.anthropic == [ "claude-sonnet-4-6" ])
    # A key inside the Nix store is rejected.
    (builtins.any (a: !a.assertion && nixpkgs.lib.hasInfix "apiKeyFile" a.message) invalid.assertions)
    # So is a state dir that is not a single path segment or is "." / "..".
    (builtins.any (a: !a.assertion && nixpkgs.lib.hasInfix "stateDir" a.message) badDir.assertions)
    (builtins.any (a: !a.assertion && nixpkgs.lib.hasInfix "stateDir" a.message) dotDir.assertions)
    # Setting api_key_file via freeform settings is rejected in favor of apiKeyFile.
    (builtins.any (a: !a.assertion && nixpkgs.lib.hasInfix "api_key_file" a.message) settingsKey.assertions)
  ];
  failures = builtins.filter (x: !x) checks;
in
if failures == [ ] then
  pkgs.writeText "llm-gateway-module-check" "module options and assertions behave\n"
else
  throw "module check failed: ${toString (builtins.length checks - builtins.length failures)}/${toString (builtins.length checks)} assertions passed"
