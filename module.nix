{ config, lib, pkgs, ... }:
let
  cfg = config.services.llm-gateway;
  inherit (lib) mkEnableOption mkIf mkOption types;

  tomlFormat = pkgs.formats.toml { };

  # Absolute state path used by the unit and the rendered config.
  stateDirPath = "/var/lib/${cfg.stateDir}";

  # Config is rendered from options so the key never lands in the Nix store.
  # The API key is read directly from the systemd credential tmpfs at start.
  configFile = tomlFormat.generate "gw-config.toml" (lib.recursiveUpdate cfg.settings {
    listen = "127.0.0.1:${toString cfg.port}";
    state_dir = stateDirPath;
    # Store only the path; CLI administration needs the same key as the service.
    api_key_file = "/run/credentials/llm-gateway.service/api-key";
    max_body_bytes = cfg.maxBodyBytes;
    profile = cfg.profile;
  });

  start = pkgs.writeShellScript "gw-start" ''
    set -eu
    exec ${cfg.package}/bin/gw serve --config ${configFile} --api-key-file "$CREDENTIALS_DIRECTORY/api-key"
  '';
in
{
  options.services.llm-gateway = {
    enable = mkEnableOption "LLM gateway";

    package = mkOption {
      type = types.package;
      default = pkgs.callPackage ./nix/gw.nix { };
      defaultText = lib.literalExpression "pkgs.callPackage ./nix/gw.nix { }";
      description = "The gw package to run.";
    };

    apiKeyFile = mkOption {
      type = types.str;
      description = "Absolute runtime path to the client API key. Never put the key in the Nix store.";
    };

    port = mkOption {
      type = types.port;
      default = 10204;
      description = "Port gw listens on. Bound to loopback; put nginx or the tailnet in front.";
    };

    stateDir = mkOption {
      type = types.str;
      default = "llm-gateway";
      description = "Subdirectory under /var/lib for accounts and the usage journal.";
    };

    maxBodyBytes = mkOption {
      type = types.ints.positive;
      default = 32 * 1024 * 1024;
      description = "Largest request body accepted.";
    };

    profile = mkOption {
      type = types.enum [ "default" "parity" ];
      default = "default";
      description = "`default` enables the token-efficiency edits; `parity` disables every one.";
    };

    settings = mkOption {
      type = tomlFormat.type;
      default = { };
      description = "Extra gw TOML configuration (e.g. combos, models, default_provider, transforms, mcp).";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = lib.hasPrefix "/" cfg.apiKeyFile && !(lib.hasPrefix "/nix/store/" cfg.apiKeyFile);
        message = "services.llm-gateway.apiKeyFile must be an absolute path outside the Nix store.";
      }
      {
        assertion = builtins.match "[a-zA-Z0-9][a-zA-Z0-9_.-]*" cfg.stateDir != null;
        message = "services.llm-gateway.stateDir must be a single directory name starting with an alphanumeric character.";
      }
      {
        assertion = !(cfg.settings ? api_key_file);
        message = "Use services.llm-gateway.apiKeyFile instead of services.llm-gateway.settings.api_key_file.";
      }
    ];

    users.users.llm-gateway = {
      isSystemUser = true;
      group = "llm-gateway";
      description = "LLM gateway service user";
    };
    users.groups.llm-gateway = { };

    environment.etc."gw/config.toml".source = configFile;
    environment.systemPackages = [ cfg.package ];

    systemd.services.llm-gateway = {
      description = "LLM gateway (gw)";
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      wantedBy = [ "multi-user.target" ];

      # Tokens live under the state directory; HOME keeps provider SDKs quiet.
      environment = {
        HOME = stateDirPath;
        RUST_LOG = "info";
      };

      serviceConfig = {
        Type = "simple";
        User = "llm-gateway";
        Group = "llm-gateway";
        StateDirectory = cfg.stateDir;
        StateDirectoryMode = "0700";
        LoadCredential = "api-key:${cfg.apiKeyFile}";
        ExecStart = start;
        Restart = "on-failure";
        RestartSec = "5s";

        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ReadWritePaths = [ stateDirPath ];
        CapabilityBoundingSet = "";
        AmbientCapabilities = "";
        LockPersonality = true;
        RestrictNamespaces = true;
        RestrictRealtime = true;
        SystemCallFilter = [ "@system-service" "~@privileged" ];
        # ring and rustls need writable-executable mappings for JIT-free code
        # paths; keeping W^X off is the conservative choice here.
        MemoryDenyWriteExecute = false;
      };
    };
  };
}
