set -euo pipefail
mkdir -p out
sudo apt-get update -qq
case "$1" in
  pdf) packages="mupdf-tools poppler-utils python3-reportlab python3-pil python3-psutil qpdfview xdotool xvfb openbox libxkbcommon-x11-0" ;;
  sizes) packages="" ;;
  *) packages="libreoffice-writer libreoffice-calc libreoffice-impress fonts-noto-core python3-docx python3-openpyxl python3-pptx python3-odf python3-pil poppler-utils xvfb openbox xdotool libxkbcommon-x11-0 libnss3 libasound2t64 libgbm1" ;;
esac
sudo apt-get install -y --no-install-recommends $packages
if [[ "$1" != sizes ]]; then
  export DISPLAY=:88
  Xvfb :88 -screen 0 1600x1200x24 -nolisten tcp &
  sleep 1
  openbox &
fi
/usr/bin/python3 "$1.py"
