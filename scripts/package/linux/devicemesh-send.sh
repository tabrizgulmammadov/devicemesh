#!/bin/sh
# "Send with DeviceMesh": a window asks which of your devices gets these files.
exec /usr/bin/devicemesh-desktop --send "$@"
