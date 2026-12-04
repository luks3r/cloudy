# Home Manager module: writes ~/.config/cloudy/config.toml and schedules
# `cloudy backup run` (systemd user timer on Linux, launchd agent on macOS).
# Settings schema: examples/config.toml. ADR-0003.
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.cloudy;
  toml = pkgs.formats.toml { };
  exe = lib.getExe cfg.package;
in
{
  options.services.cloudy = {
    enable = lib.mkEnableOption "cloudy scheduled backups";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "cloudy.packages.\${system}.default";
    };

    settings = lib.mkOption {
      type = toml.type;
      default = { };
      description = "cloudy config, written as TOML. Schema: examples/config.toml.";
    };

    schedule = {
      onCalendar = lib.mkOption {
        type = lib.types.str;
        default = "hourly";
        description = "systemd OnCalendar expression (Linux).";
      };
      interval = lib.mkOption {
        type = lib.types.ints.positive;
        default = 3600;
        description = "launchd StartInterval in seconds (macOS).";
      };
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        home.packages = [ cfg.package ];
        xdg.configFile."cloudy/config.toml".source = toml.generate "cloudy-config.toml" cfg.settings;
      }

      (lib.mkIf pkgs.stdenv.hostPlatform.isLinux {
        systemd.user.services.cloudy-backup = {
          Unit.Description = "cloudy backup";
          Service = {
            Type = "oneshot";
            ExecStart = "${exe} backup run";
            Nice = 10;
            IOSchedulingClass = "idle";
          };
        };
        systemd.user.timers.cloudy-backup = {
          Unit.Description = "cloudy backup schedule";
          Timer = {
            OnCalendar = cfg.schedule.onCalendar;
            Persistent = true;
            RandomizedDelaySec = "5m";
          };
          Install.WantedBy = [ "timers.target" ];
        };
      })

      (lib.mkIf pkgs.stdenv.hostPlatform.isDarwin {
        launchd.agents.cloudy-backup = {
          enable = true;
          config = {
            ProgramArguments = [
              exe
              "backup"
              "run"
            ];
            StartInterval = cfg.schedule.interval;
            ProcessType = "Background";
            LowPriorityIO = true;
            StandardOutPath = "${config.home.homeDirectory}/Library/Logs/cloudy-backup.log";
            StandardErrorPath = "${config.home.homeDirectory}/Library/Logs/cloudy-backup.log";
          };
        };
      })
    ]
  );
}
