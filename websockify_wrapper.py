#!/usr/bin/env python3
"""Websockify wrapper that adds pong timeout detection.

Standard websockify sends WebSocket pings on --heartbeat but never checks
if pongs come back. This wrapper adds tracking so that if a pong is not
received before the next heartbeat fires, the connection is closed. This
handles the case where a browser tab is suspended (e.g. Safari on iOS)
and stops responding to pings.
"""

import time
from websockify.websocketproxy import (
    ProxyRequestHandler, WebSocketProxy, websockify_init,
)


class PongTimeoutHandler(ProxyRequestHandler):

    def do_proxy(self, target):
        # Monkey-patch handle_pong on the WebSocket object to track receipt
        self._last_pong = time.time()
        self._ping_outstanding = False

        original_handle_pong = self.request.handle_pong
        def tracked_handle_pong(data):
            self._last_pong = time.time()
            self._ping_outstanding = False
            original_handle_pong(data)
        self.request.handle_pong = tracked_handle_pong

        super().do_proxy(target)

    def send_ping(self, data=b''):
        if self._ping_outstanding:
            # Previous ping got no pong before the next heartbeat
            elapsed = time.time() - self._last_pong
            self.log_message("Pong timeout (%.1fs since last pong), closing",
                             elapsed)
            raise self.CClose(1000, "Pong timeout")

        self._ping_outstanding = True
        super().send_ping(data)


# Patch the default argument of WebSocketProxy.__init__ so that our handler
# is used instead of the original ProxyRequestHandler. The default is
# captured at class definition time, so we must patch __init__.__defaults__.
original_defaults = list(WebSocketProxy.__init__.__defaults__)
original_defaults[0] = PongTimeoutHandler
WebSocketProxy.__init__.__defaults__ = tuple(original_defaults)

if __name__ == '__main__':
    websockify_init()
