"""Observe a single unobstructed X11 client on the private benchmark display."""
from dataclasses import dataclass
import time

from PIL import Image
import psutil


@dataclass(frozen=True)
class Client:
    xid: int
    pid: int
    rect: tuple


def selected(clients, active, owned, overlays):
    # On the isolated display any second visible application is unexpected.
    if len(clients) != 1:
        return None
    client, = clients
    if client.xid != active or client.pid not in owned:
        return None
    l, t, r, b = client.rect
    for pid, (x, y, right, bottom) in overlays:
        if pid in owned or (x < r and right > l and y < b and bottom > t):
            return None
    return client


class Display:
    def __init__(self):
        from Xlib import display, X, error
        self.last = None
        self.d = display.Display()
        self.d.res_query_version()
        self.root = self.d.screen().root
        self.X = X
        self.errors = (error.BadWindow, error.BadDrawable, error.BadMatch)
        self.atoms = {a: self.d.intern_atom(a) for a in
                      ('_NET_CLIENT_LIST_STACKING', '_NET_ACTIVE_WINDOW', '_NET_WM_PID')}

    def prop(self, win, key):
        result = win.get_full_property(self.atoms[key], self.X.AnyPropertyType)
        return list(result.value) if result else []

    def pid(self, win):
        ids = self.d.res_query_client_ids([dict(client=win.id, mask=2)]).ids
        for entry in ids:
            if entry.value:
                return entry.value[0]
        return next(iter(self.prop(win, '_NET_WM_PID')), None)

    def visible(self, win):
        attr = win.get_attributes()
        if attr.map_state != self.X.IsViewable or attr.win_class == self.X.InputOnly:
            return None
        geo = win.get_geometry()
        loc = self.root.translate_coords(win, 0, 0)
        return (loc.x, loc.y, loc.x + geo.width, loc.y + geo.height)

    def capture(self, proc):
        # Freeze stacking while checking the window and reading its drawable.
        self.d.grab_server()
        try:
            ids = self.prop(self.root, '_NET_CLIENT_LIST_STACKING')
            active = self.prop(self.root, '_NET_ACTIVE_WINDOW')
            if not active or active[0] not in ids:
                return None
            clients = []
            for xid in ids:
                win = self.d.create_resource_object('window', xid)
                box = self.visible(win)
                if box:
                    clients.append(Client(xid, self.pid(win), box))
            target = self.d.create_resource_object('window', active[0])
            frame = target
            while (parent := frame.query_tree().parent).id != self.root.id:
                frame = parent
            overlays = []
            for other in self.root.query_tree().children:
                if other.id == frame.id:
                    continue
                box = self.visible(other)
                if box and other.get_attributes().override_redirect:
                    overlays.append((self.pid(other), box))
            root = psutil.Process(proc.pid)
            owned = {root.pid, *(p.pid for p in root.children(recursive=True))}
            client = selected(clients, active[0], owned, overlays)
            if not client:
                state = (clients, active, overlays)
                if state != self.last:
                    print('No sole active owned client', state, flush=True)
                    self.last = state
                return None
            l, t, r, b = client.rect
            if l < 0 or t < 0 or r > 1600 or b > 1200:
                return None
            stamp = time.perf_counter()
            pixels = target.get_image(0, 0, r-l, b-t, self.X.ZPixmap, 0xffffffff)
            end = time.perf_counter()
        except self.errors:
            return None
        finally:
            self.d.ungrab_server()
            self.d.flush()
        # Preserve desktop coordinates for the fixed crops, with no external pixels.
        im = Image.new('RGB', (1600, 1200))
        im.paste(Image.frombytes('RGB', (r-l, b-t), pixels.data, 'raw', 'BGRX'), (l, t))
        return stamp, client, im, end
