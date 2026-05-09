{
  lib,
  rustPlatform,
  pkg-config,
  openssl,
}:

let
  cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
in
rustPlatform.buildRustPackage {
  pname = cargoToml.package.name;
  version = cargoToml.package.version;

  src = lib.cleanSource ./.;
  cargoLock.lockFile = ./Cargo.lock;

  nativeBuildInputs = [ pkg-config ];
  buildInputs = [ openssl ];

  meta = {
    description = cargoToml.package.description;
    license = lib.licenses.gpl3Only;
    mainProgram = "elekter";
  };
}
