{
  description = "Index a document library into BibLaTeX entries, with a staging-directory service";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs { inherit system; };
        cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);

        # External programs the extractor shells out to. If one is missing the
        # extractor degrades gracefully, but shipping them means nothing is.
        runtimeTools = with pkgs; [
          poppler-utils # pdfinfo, pdftotext, pdftoppm
          tesseract # OCR for image-only PDFs
          djvulibre # djvutxt, ddjvu for .djvu
          calibre # ebook-meta / ebook-convert for .epub/.mobi
          libnotify # notify-send for staging notifications
        ];
      in
      {
        packages = {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = cargoToml.package.name;
            version = cargoToml.package.version;
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = with pkgs; [
              pkg-config
              makeWrapper
              cmake
              perl
            ];

            # `zstd-sys` refuses to build without libzstd on PKG_CONFIG_PATH.
            # OpenSSL is deliberately NOT a build input: `aws-lc-sys` inspects
            # any OpenSSL dev tree it can find, mistakes it for a broken AWS-LC
            # and panics. With nothing to find it builds its bundled copy.
            buildInputs = with pkgs; [
              zstd
            ];

            AWS_LC_SYS_CMAKE_BUILDER = "1";

            # Put the runtime tools on PATH for the wrapped binary, so the
            # systemd unit needs no extra environment.
            postInstall = ''
              wrapProgram $out/bin/biblio-extractor \
                --prefix PATH : ${pkgs.lib.makeBinPath runtimeTools}
            '';

            meta = {
              description = cargoToml.package.description;
              license = pkgs.lib.licenses.gpl3Plus;
              mainProgram = "biblio-extractor";
            };
          };
        };

        devShells.default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [
            rustc
            cargo
            rustfmt
            clippy
            rust-analyzer
            pkg-config
          ];
          buildInputs = runtimeTools;
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        };

        formatter = pkgs.nixfmt;
      }
    )
    // {
      # NixOS module: import it and set `services.biblio-extractor.*`.
      nixosModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        let
          cfg = config.services.biblio-extractor;
        in
        {
          options.services.biblio-extractor = {
            enable = lib.mkEnableOption "the biblio-extractor staging watcher";

            package = lib.mkOption {
              type = lib.types.package;
              default = self.packages.${pkgs.system}.default;
              defaultText = lib.literalMD "this flake's default package";
              description = "The biblio-extractor package to run.";
            };

            collection = lib.mkOption {
              type = lib.types.str;
              example = "/mnt/drive/docs";
              description = ''
                Root of the document collection. Every `file` field is written
                relative to this path, so the .bib stays portable.
              '';
            };

            staging = lib.mkOption {
              type = lib.types.str;
              default = "${cfg.collection}/organizar";
              defaultText = lib.literalExpression ''"''${config.services.biblio-extractor.collection}/organizar"'';
              description = "Directory watched for newly added documents.";
            };

            flat = lib.mkOption {
              type = lib.types.str;
              default = "${cfg.collection}/flat";
              defaultText = lib.literalExpression ''"''${config.services.biblio-extractor.collection}/flat"'';
              description = ''
                Directory finished documents are moved into, renamed to
                `<citekey>.<ext>`.
              '';
            };

            bibliography = lib.mkOption {
              type = lib.types.str;
              example = "/home/you/proj/acad/bibliografia/biblio.bib";
              description = "The main .bib file that approved entries are merged into.";
            };

            approve = lib.mkOption {
              type = lib.types.enum [
                "auto"
                "review"
              ];
              default = "review";
              description = ''
                `auto` files a new document immediately; `review` holds it in a
                queue until you approve it, which is safer because the reading
                heuristics are imperfect.
              '';
            };

            minConfidence = lib.mkOption {
              type = lib.types.ints.between 0 100;
              default = 70;
              description = ''
                With `approve = "auto"`, entries scoring below this are held for
                review instead of being filed silently.
              '';
            };

            notify = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = "Send a desktop notification when documents appear in staging.";
            };

            watchInterval = lib.mkOption {
              type = lib.types.ints.positive;
              default = 60;
              description = "Seconds between scans of the staging directory.";
            };

            ignore = lib.mkOption {
              type = lib.types.nullOr lib.types.path;
              default = null;
              example = "/home/you/.config/biblio-ignore.txt";
              description = ''
                File of path patterns to skip, one per line. Lines beginning
                with `#` are comments; `*.ext` matches a filename suffix and a
                trailing `/` matches a directory subtree. Documents matching it
                are left out of scanning, the review queue and the service.
              '';
            };

            desktopUser = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              example = "caiog";
              description = ''
                User whose desktop session receives notifications. Required for
                notifications when the service runs as a system unit, because
                notify-send needs that user's display.
              '';
            };

            user = lib.mkOption {
              type = lib.types.str;
              default = "biblio";
              description = "User the service runs as.";
            };

            createUser = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = ''
                Whether to declare `user` as a system account. Set this to
                `false` when `user` names an existing human account — declaring
                a normal user as a system user is a configuration error.
              '';
            };

            group = lib.mkOption {
              type = lib.types.str;
              default = "users";
              description = "Group the service runs as; needs write access to the collection and the .bib directory.";
            };
          };

          config = lib.mkIf cfg.enable {
            systemd.services.biblio-extractor = {
              description = "biblio-extractor staging watcher";
              after = [ "network-online.target" ];
              wants = [ "network-online.target" ];
              wantedBy = [ "multi-user.target" ];

              environment = {
                BIBLIO_COLLECTION = cfg.collection;
                BIBLIO_STAGING = cfg.staging;
                BIBLIO_FLAT = cfg.flat;
                BIBLIO_BIB = cfg.bibliography;
                BIBLIO_APPROVE = cfg.approve;
                BIBLIO_MIN_CONFIDENCE = toString cfg.minConfidence;
                BIBLIO_NOTIFY = if cfg.notify then "1" else "0";
                BIBLIO_WATCH_INTERVAL = toString cfg.watchInterval;
              }
              // lib.optionalAttrs (cfg.desktopUser != null) {
                BIBLIO_NOTIFY_USER = cfg.desktopUser;
              }
              // lib.optionalAttrs (cfg.ignore != null) {
                BIBLIO_IGNORE = toString cfg.ignore;
              };

              serviceConfig = {
                Type = "simple";
                ExecStart = "${cfg.package}/bin/biblio-extractor serve";
                Restart = "on-failure";
                RestartSec = "30s";
                User = cfg.user;
                Group = cfg.group;
                StateDirectory = "biblio-extractor";
                WorkingDirectory = "/var/lib/biblio-extractor";
                # The library and the .bib live outside the store.
                ReadWritePaths = [
                  cfg.staging
                  cfg.flat
                  (builtins.dirOf cfg.bibliography)
                ];
              };
            };

            # Only create an account when the service runs as its own dedicated
            # user. When `user` names an existing human account (the common
            # case, so the service can write the bibliography in a home
            # directory), declaring it again would clash with that account's
            # own `isNormalUser` setting.
            users.users = lib.mkIf (cfg.user != "root" && cfg.createUser) {
              ${cfg.user} = {
                isSystemUser = true;
                group = cfg.group;
                home = "/var/lib/biblio-extractor";
                createHome = true;
                description = "biblio-extractor service user";
              };
            };
          };
        };
    };
}
