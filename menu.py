# Nuke runs this because the TRender+ folder is on its plugin path:
#     nuke.pluginAddPath("./JKrender")   in ~/.nuke/init.py
import TRender_NukeIntegration as _jk

_jk.install_menu()
