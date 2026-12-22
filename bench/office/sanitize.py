"""Strip document properties before hashing or opening a generated fixture."""
from io import BytesIO
from zipfile import ZipFile
from xml.etree import ElementTree as ET


def sanitize(path):
    clean = BytesIO()
    with ZipFile(path) as src, ZipFile(clean, 'w') as dest:
        for item in src.infolist():
            data = src.read(item)
            if item.filename in ('docProps/core.xml', 'docProps/app.xml', 'meta.xml'):
                root = ET.fromstring(data)
                for child in list(root):
                    if item.filename == 'docProps/core.xml' or child.tag.split('}')[-1] in (
                            'Company', 'Manager', 'Template', 'HyperlinkBase'):
                        root.remove(child)
                    elif item.filename == 'meta.xml':
                        child.clear()
                data = ET.tostring(root, encoding='utf-8', xml_declaration=True)
            dest.writestr(item, data)
    path.write_bytes(clean.getvalue())
