# dmgbuild settings for Deskbridge's disk image (build-dmg.sh runs it):
#
#   dmgbuild -s packaging/macos/dmg-settings.py -D app=path/to/Deskbridge.app \
#            -D background=packaging/macos/dmg/background.png -D icon=packaging/macos/Deskbridge.icns \
#            Deskbridge out.dmg
#
# The window: the app on the left, an Applications link on the right, an arrow between them
# (drawn into the background by packaging/icon/make_icon.py, which also sets where the icons go:
# keep DMG_WINDOW, DMG_ICONS and DMG_ICON_SIZE there in step with this file). dmgbuild finds
# background@2x.png beside background.png and combines the two for Retina screens.
import os.path

app = defines["app"]  # noqa: F821 (dmgbuild provides `defines`)
name = os.path.basename(app)

format = "ULFO"  # LZFSE: smaller and faster than UDZO; macOS 10.11 and later
filesystem = "HFS+"
files = [app]
symlinks = {"Applications": "/Applications"}
hide_extensions = [name]
icon = defines.get("icon")  # noqa: F821
background = defines["background"]  # noqa: F821

window_rect = ((200, 140), (640, 400))
default_view = "icon-view"
show_toolbar = False
show_status_bar = False
show_tab_view = False
show_pathbar = False
show_sidebar = False
show_icon_preview = False
show_item_info = False
icon_size = 128
text_size = 13
label_pos = "bottom"
arrange_by = None
icon_locations = {name: (170, 185), "Applications": (470, 185)}
