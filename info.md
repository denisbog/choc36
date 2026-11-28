ls -l /dev/serial/by-id/ | grep choc

herdr pane read w81:p4 --source recent-unwrapped --lines 2000 --format text

bluetoothctl power off

defmt-print -e target/thumbv7em-none-eabihf/release/choc36-fw serial --path /dev/ttyACM1
