#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
out=.artifacts/site
mkdir -p "$out/images"
cp site/index.html site/site.css web/style.css web/icon-light.png web/icon-dark.png web/apple-touch-icon.png web/favicon.ico "$out/"
for image in homelab_command_1872x1404_2bit weather_800x480_1bit infra_containers_800x480_1bit alert_pin_800x480_1bit; do
  cp "crates/vellum-render/tests/golden/$image.png" "$out/images/"
done
