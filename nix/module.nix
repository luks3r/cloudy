# Home Manager module: writes ~/.config/cloudy/config.toml and schedules
# `cloudy <job> run` per configured job (systemd user timer on Linux,
# launchd agent on macOS, optionally via CloudyRunner.app for TCC: ADR-0008).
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
  inherit (pkgs.stdenv.hostPlatform) isLinux isDarwin;

  jobDefaults = {
    backup = {
      onCalendar = "hourly";
      interval = 3600;
    };
    archive = {
      onCalendar = "daily";
      interval = 86400;
    };
  };

  scheduleOption =
    job: d:
    lib.mkOption {
      default = { };
      description = "Schedule for `cloudy ${job} run`.";
      type = lib.types.submodule {
        options = {
          enable = lib.mkOption {
            type = lib.types.bool;
            default = cfg.settings ? ${job};
            defaultText = lib.literalExpression "settings ? ${job}";
            description = "Run on a timer. macOS: TCC-protected sources (Downloads, Documents) need `macosRunner`.";
          };
          onCalendar = lib.mkOption {
            type = lib.types.str;
            default = d.onCalendar;
            description = "systemd OnCalendar expression (Linux).";
          };
          interval = lib.mkOption {
            type = lib.types.ints.positive;
            default = d.interval;
            description = "launchd StartInterval in seconds (macOS).";
          };
        };
      };
    };

  enabledJobs = lib.filterAttrs (_: s: s.enable) cfg.schedule;

  systemdUnits = lib.mapAttrs' (job: s: {
    name = "cloudy-${job}";
    value = {
      service = {
        Unit.Description = "cloudy ${job}";
        Service = {
          Type = "oneshot";
          ExecStart = "${exe} ${job} run";
          Nice = 10;
          IOSchedulingClass = "idle";
        };
      };
      timer = {
        Unit.Description = "cloudy ${job} schedule";
        Timer = {
          OnCalendar = s.onCalendar;
          Persistent = true;
          RandomizedDelaySec = "5m";
        };
        Install.WantedBy = [ "timers.target" ];
      };
    };
  }) enabledJobs;

  # Runner spawns cloudy as a child, so TCC checks the app's stable identity.
  launchdProgram =
    lib.optional (cfg.macosRunner != null) "${cfg.macosRunner}/Contents/MacOS/CloudyRunner"
    ++ [ exe ];

  logFile = job: "${config.home.homeDirectory}/Library/Logs/cloudy-${job}.log";
in
{
  options.services.cloudy = {
    enable = lib.mkEnableOption "cloudy backup and archive";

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

    schedule = lib.mapAttrs scheduleOption jobDefaults;

    macosRunner = lib.mkOption {
      type = lib.types.nullOr (lib.types.strMatching "/.*\\.app");
      default = null;
      example = lib.literalExpression ''"''${config.home.homeDirectory}/Applications/CloudyRunner.app"'';
      description = ''
        macOS: absolute path to the installed CloudyRunner.app (`macos/CloudyRunner/install.sh`).
        launchd agents run cloudy through it so one TCC grant survives Nix updates.
        A string, not a Nix path: the app must stay outside the store.
      '';
    };
  };

  config = lib.mkIf cfg.enable (
    lib.mkMerge [
      {
        home.packages = [ cfg.package ];
        xdg.configFile."cloudy/config.toml".source = toml.generate "cloudy-config.toml" cfg.settings;
      }

      (lib.mkIf isLinux {
        systemd.user.services = lib.mapAttrs (_: u: u.service) systemdUnits;
        systemd.user.timers = lib.mapAttrs (_: u: u.timer) systemdUnits;
      })

      (lib.mkIf isDarwin {
        launchd.agents = lib.mapAttrs' (job: s: {
          name = "cloudy-${job}";
          value = {
            enable = true;
            config = {
              ProgramArguments = launchdProgram ++ [
                job
                "run"
              ];
              StartInterval = s.interval;
              ProcessType = "Background";
              LowPriorityIO = true;
              StandardOutPath = logFile job;
              StandardErrorPath = logFile job;
            };
          };
        }) enabledJobs;
      })
    ]
  );
}
