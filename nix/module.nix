# Home Manager module: writes ~/.config/cloudy/config.toml and schedules
# `cloudy <job> run` per configured job (systemd user timer on Linux,
# launchd agent on macOS, optionally via CloudyRunner.app for TCC: ADR-0008).
# With `settings.archive.mount`, also keeps `cloudy mount` running (ADR-0013).
# macOS `files.enable`: `cloudy serve` for the Finder extension (ADR-0020).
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

  # One schedule shape for both platforms: launchd StartCalendarInterval
  # (catches up after sleep, unlike StartInterval) and systemd OnCalendar.
  jobDefaults = {
    backup = {
      hours = null;
      minute = 0;
    };
    archive = {
      hours = [ 12 ];
      minute = 30;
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
            description = "Run on a schedule. macOS: TCC-protected sources (Downloads, Documents) need `macosRunner`.";
          };
          hours = lib.mkOption {
            type = lib.types.nullOr (lib.types.listOf (lib.types.ints.between 0 23));
            default = d.hours;
            example = [
              9
              21
            ];
            description = "Hours of the day to run at; `null` = every hour.";
          };
          minute = lib.mkOption {
            type = lib.types.ints.between 0 59;
            default = d.minute;
            description = "Minute of the hour to run at.";
          };
        };
      };
    };

  pad = n: lib.fixedWidthNumber 2 n;
  onCalendar =
    s:
    let
      hours = if s.hours == null then "*" else lib.concatMapStringsSep "," pad s.hours;
    in
    "*-*-* ${hours}:${pad s.minute}:00";
  calendarInterval =
    s:
    if s.hours == null then
      [ { Minute = s.minute; } ]
    else
      map (h: {
        Hour = h;
        Minute = s.minute;
      }) s.hours;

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
          OnCalendar = onCalendar s;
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

  mount = cfg.settings.archive.mount or null;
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

    files.enable = lib.mkEnableOption ''
      macOS: the launchd agent `cloudy serve` (Mach service `dev.cloudy.serve`,
      started on demand) that the Finder extension in `macos/Cloudy` reads the
      archive through. Install the app with `macos/Cloudy/build.sh install`
    '';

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

      # FUSE via fusermount3 from the OS (setuid; not in the Nix store).
      (lib.mkIf (isLinux && mount != null) {
        systemd.user.services.cloudy-mount = {
          Unit.Description = "cloudy archive at ${mount.point}";
          Service = {
            Type = "notify";
            ExecStart = "${exe} mount";
            ExecStopPost = "-/usr/bin/fusermount3 -uz ${mount.point}";
            Restart = "on-failure";
            RestartSec = 30;
          };
          Install.WantedBy = [ "default.target" ];
        };
      })

      # nfsmount: no macFUSE, no kernel extension; restarted if rclone dies.
      (lib.mkIf (isDarwin && mount != null) {
        launchd.agents.cloudy-mount = {
          enable = true;
          config = {
            ProgramArguments = [
              exe
              "mount"
            ];
            RunAtLoad = true;
            KeepAlive.SuccessfulExit = false;
            ThrottleInterval = 60;
            EnvironmentVariables.CLOUDY_LOG_FILE = logFile "mount";
            StandardOutPath = logFile "mount";
            StandardErrorPath = logFile "mount";
          };
        };
      })

      # No TCC needs: it reads the state dir and talks to rclone only.
      (lib.mkIf (isDarwin && cfg.files.enable) {
        assertions = [
          {
            assertion = cfg.settings ? archive;
            message = "services.cloudy.files.enable needs settings.archive";
          }
        ];
        launchd.agents.cloudy-serve = {
          enable = true;
          config = {
            ProgramArguments = [
              exe
              "serve"
            ];
            MachServices."dev.cloudy.serve" = true;
            EnvironmentVariables.CLOUDY_LOG_FILE = logFile "serve";
            StandardOutPath = logFile "serve";
            StandardErrorPath = logFile "serve";
          };
        };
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
              StartCalendarInterval = calendarInterval s;
              # cloudy rotates this file itself (launchd never does).
              EnvironmentVariables.CLOUDY_LOG_FILE = logFile job;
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
