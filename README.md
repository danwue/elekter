# elekter

Schedule devices using Estonian electricity prices and override individual outputs from a web browser.

## Usage

Run `elekter config.toml` with exactly one TOML file. **Starting the daemon applies the current schedule as soon as prices load.** The old `-n` and `--dry-run` options now exit with a usage error before any commands run.

## Web interface

Open `http://localhost:8080` or `http://<host>:8080` from another computer. The server listens on `0.0.0.0:8080` without authentication. **Anyone who can reach the port can control the configured outputs.** Limit access to a trusted network. The NixOS module leaves firewall settings unchanged.

The grid shows the remaining quarter-hours of today in local Estonian time. Prices include the configured grid rate and exclude VAT. Each device column shows the scheduled state. The daemon does not read back the physical state.

Select a cell, choose the time range and apply **On**, **Off** or **Automatic**. The end time is exclusive. Changes to the current interval take effect immediately for that device. An amber outline marks an override.

Later edits replace earlier ones in the selected range. **Automatic** restores the original price-based schedule. Overrides can exceed the configured ratios and do not change other intervals. They are kept in memory until midnight or a restart.

## Scheduling

The daemon fetches today's prices from Elering at startup and at midnight. If the request fails, the response cannot be decoded or the price list is empty, the page stays available and the daemon retries at the next quarter-hour. It sends no commands while waiting for prices.

Once prices are available, the daemon applies the current interval and repeats at each quarter-hour. Device commands run concurrently with a 30-second timeout. If a command fails, the daemon logs the failure and continues.

## Configuration

Define each output in its own TOML table. The examples use `curl --fail` so HTTP errors produce a nonzero exit status that elekter can log.

```toml
[package]
# Rated based on selected network package, specifying prices in EUR/MWh without VAT
day = 36.93548387096774 # Package 4 as of October 2025: Day Rate: 45.8 EUR/MWh with VAT (24%)
night = 20.967741935483872 # Package 4 as of October 2025: Night Rate: 26 EUR/MWh with VAT (24%)

[floor]
# Enabled floor heating always if price is below 25 EUR/MWh
threshold = 25.0
# Make sure that floor heating is enabled at least 50% of the time (during one day)
ratio_min = 0.5
cmd_on = [ 'curl', '--fail', 'http://192.168.1.30/relay/0?turn=on' ]
cmd_off = [ 'curl', '--fail', 'http://192.168.1.30/relay/0?turn=off' ]

[water]
# Enabled warm water heating always if price is below 25 EUR/MWh
threshold = 25.0
# Make sure that warm water heating is enabled at least 15% of the time for all 9 hour sliding windows of the day
ratio_min = 0.15
window = '9h'
cmd_on = [ 'curl', '--fail', 'http://192.168.1.31/relay/0?turn=on' ]
cmd_off = [ 'curl', '--fail', 'http://192.168.1.31/relay/0?turn=off' ]

[heating]
# Enabled auxiliary heating if price is below 25 EUR/MWh
threshold = 25.0
# Make sure that auxiliary heating is never enabled more than 50% of the time (during one day)
ratio_max = 0.5
cmd_on = [ 'curl', '--fail', 'http://192.168.1.32/relay/0?turn=on' ]
cmd_off = [ 'curl', '--fail', 'http://192.168.1.32/relay/0?turn=off' ]
```

You can configure any number of outputs. Only the name `package` is reserved for grid rates.

* `threshold` enables the output at or below the specified price, subject to the ratio limits.
* `ratio_min` sets the minimum fraction of intervals to enable.
* `ratio_max` sets the maximum fraction of intervals to enable and requires `threshold`.
* `window` sets the length of each sliding window. Specify exactly one of `ratio_min` or `ratio_max` when using it.
* `cmd_on` and `cmd_off` each contain a command followed by its arguments.

Omit `window` to apply limits to the whole calendar day. You can then use both ratios together. If a window exceeds the available intervals, it covers the whole day. For example, a `24h` window on a 23-hour day covers all 92 quarter-hours.

Note that all prices are always without value added taxes (VAT) and in EUR/MWh.

## NixOS Service

This repository exposes a flake package and a NixOS module. Add it as an input to your system flake and import the module:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    elekter.url = "github:danwue/elekter";
  };

  outputs =
    { nixpkgs, elekter, ... }:
    {
      nixosConfigurations.example-host = nixpkgs.lib.nixosSystem {
        system = "x86_64-linux";
        modules = [
          elekter.nixosModules.default
          (
            { lib, pkgs, ... }:
            {
              services.elekter = {
                enable = true;

                settings = {
                  package = {
                    # Rates based on selected network package, in EUR/MWh without VAT.
                    day = 36.93548387096774;
                    night = 20.967741935483872;
                  };

                  floor = {
                    threshold = 25.0;
                    ratio_min = 0.5;
                    cmd_on = [ (lib.getExe pkgs.curl) "--fail" "http://192.168.1.30/relay/0?turn=on" ];
                    cmd_off = [ (lib.getExe pkgs.curl) "--fail" "http://192.168.1.30/relay/0?turn=off" ];
                  };

                  water = {
                    threshold = 25.0;
                    ratio_min = 0.15;
                    window = "9h";
                    cmd_on = [ (lib.getExe pkgs.curl) "--fail" "http://192.168.1.31/relay/0?turn=on" ];
                    cmd_off = [ (lib.getExe pkgs.curl) "--fail" "http://192.168.1.31/relay/0?turn=off" ];
                  };
                };
              };
            }
          )
        ];
      };
    };
}
```

The module writes `services.elekter.settings` as a TOML configuration file, runs the daemon as a systemd service with `DynamicUser=true`, and sets `Restart=on-failure` so systemd respawns it after crashes.

## Authors

<a href="https://github.com/danwue/elekter/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=danwue/elekter" alt="contrib.rocks image" />
</a>

## Version History

* 0.0.1
    * Initial Release

## License

Distributed under the GPLv3 License. See `LICENSE.md` for more information.
