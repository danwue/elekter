{
  lib,
  rustPlatform,
  pkg-config,
  aws-lc,
  cacert,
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
  nativeCheckInputs = [ cacert ];
  buildInputs = [ aws-lc ];
  env.AWS_LC_SYS_USE_SYSTEM = true;

  meta = {
    description = cargoToml.package.description;
    license = lib.licenses.gpl3Only;
    mainProgram = "elekter";
  };
}
