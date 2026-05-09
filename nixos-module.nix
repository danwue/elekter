{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.elekter;
  settingsFormat = pkgs.formats.toml { };
  configFile = settingsFormat.generate "elekter.toml" cfg.settings;
in
{
  options.services.elekter = {
    enable = lib.mkEnableOption "elekter electricity price automation daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./package.nix { };
      description = "The elekter package to run.";
    };

    settings = lib.mkOption {
      type = settingsFormat.type;
      description = "elekter configuration rendered as TOML.";
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.services.elekter = {
      description = "Electricity price automation daemon";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];

      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} ${configFile}";
        DynamicUser = true;
        Restart = "on-failure";
      };
    };
  };
}
