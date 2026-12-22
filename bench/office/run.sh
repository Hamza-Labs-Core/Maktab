set -euo pipefail
mkdir -p out
sudo apt-get update -qq
case "$1" in
  pdf|allpages) packages="mupdf-tools poppler-utils qpdfview xdotool xvfb openbox libxkbcommon-x11-0" ;;
  sizes) packages="" ;;
  *) packages="libcups2t64 libfontconfig1 libxinerama1 fonts-noto-core poppler-utils xvfb openbox xdotool libxkbcommon-x11-0 libnss3 libasound2t64 libgbm1 libxcb-shape0 libpulse0 libxss1 libxkbcommon0 libxcb-xinerama0 libxcb-cursor0 libglu1-mesa libgtk-3-0t64 libqt5gui5t64 libxcb-xfixes0 libxcb-render-util0 libxcb-icccm4 libxcb-keysyms1 libxcb-randr0 libxcb-xkb1 libxcb-xinput0 libxcb-xinerama0 libxcb-glx0 libxcb-sync1 libx11-xcb1 libxtst6 libxv1 libxcb-util1 libnotify4 libsecret-1-0" ;;
esac
sudo apt-get install -y --no-install-recommends python3-venv $packages
if [[ "$1" == sizes ]]; then
  /usr/bin/python3 sizes.py
  exit
fi
/usr/bin/python3 -m venv .venv
source .venv/bin/activate
pip install --require-hashes -r build.txt
pip install --no-build-isolation --require-hashes -r requirements.txt
python test_timing.py
if [[ "$1" != pdf && "$1" != allpages && "$1" != drawio ]]; then
  python -c 'from common import libreoffice; libreoffice()'
  sudo apt-get install -y --no-install-recommends ./LibreOffice/*/DEBS/*.deb
  ln -s /opt/libreoffice26.8/program/soffice .venv/bin/libreoffice
fi
export DISPLAY=:88
Xvfb :88 -screen 0 1600x1200x24 -nolisten tcp &
timeout 15 bash -c 'until xdotool getdisplaygeometry 2>/dev/null; do :; done'
openbox --startup "touch $PWD/display-ready" &
timeout 15 bash -c 'until test -f display-ready; do xdotool getdisplaygeometry >/dev/null 2>&1 || true; done'
case "$1" in
  arabic) python arabic.py; python copy_order.py out ;;
  pdf|allpages) python "$1.py" ;;
  *) python office.py "$1" ;;
esac
