"""A panel of so many pixels at the top of an X display, as a desktop's: panel.py WIDTH HEIGHT."""
import sys

from Xlib import X, Xatom, display

width, height = int(sys.argv[1]), int(sys.argv[2])
server = display.Display()
screen = server.screen()
window = screen.root.create_window(0, 0, width, height, 0, screen.root_depth, X.InputOutput, X.CopyFromParent, background_pixel=screen.black_pixel)
atom = server.intern_atom
window.change_property(atom("_NET_WM_WINDOW_TYPE"), Xatom.ATOM, 32, [atom("_NET_WM_WINDOW_TYPE_DOCK")])
window.change_property(atom("_NET_WM_STRUT"), Xatom.CARDINAL, 32, [0, 0, height, 0])
window.change_property(atom("_NET_WM_STRUT_PARTIAL"), Xatom.CARDINAL, 32, [0, 0, height, 0, 0, 0, 0, 0, 0, width - 1, 0, 0])
window.map()
server.flush()
while True:
    server.next_event()
