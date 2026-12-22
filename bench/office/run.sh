set -euo pipefail
mkdir -p out
sudo apt-get update -qq
case "$1" in
  pdf|allpages) packages="mupdf-tools poppler-utils python3-reportlab python3-pil python3-psutil qpdfview xdotool xvfb openbox libxkbcommon-x11-0" ;;
  sizes) packages="" ;;
  *) packages="libreoffice-writer libreoffice-calc libreoffice-impress fonts-noto-core python3-docx python3-openpyxl python3-venv python3-psutil python3-odf python3-pil poppler-utils xvfb openbox xdotool libxkbcommon-x11-0 libnss3 libasound2t64 libgbm1 libxcb-shape0 libpulse0 libxss1 libxkbcommon0 libxcb-xinerama0 libxcb-cursor0 libglu1-mesa libgtk-3-0t64 libqt5gui5t64 libxcb-xfixes0 libxcb-render-util0 libxcb-icccm4 libxcb-keysyms1 libxcb-randr0 libxcb-xkb1 libxcb-xinput0 libxcb-xinerama0 libxcb-glx0 libxcb-sync1 libx11-xcb1 libxtst6 libxv1 libxcb-util1 libnotify4 libsecret-1-0" ;;
esac
sudo apt-get install -y --no-install-recommends $packages
if [[ "$1" != sizes ]]; then
  export DISPLAY=:88
  Xvfb :88 -screen 0 1600x1200x24 -nolisten tcp &
  sleep 1
  openbox &
fi
if [[ "$1" != pdf && "$1" != allpages && "$1" != sizes ]]; then
  /usr/bin/python3 -m venv --system-site-packages /tmp/office-env
  /tmp/office-env/bin/pip install python-pptx==1.0.2
  if [[ "$1" == arabic ]]; then
    /tmp/office-env/bin/python arabic.py
    /usr/bin/python3 copy_order.py out
  else
    /tmp/office-env/bin/python office.py "$1"
  fi
else
  /usr/bin/python3 "$1.py"
fi
