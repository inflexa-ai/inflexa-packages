"""A proxy on localhost whose first upload of a layer stalls, for images/test-publish.sh.

stall-proxy.py <port> <port of the registry> <file that it makes at the stall>
"""

import pathlib
import re
import socket
import socketserver
import sys
import threading
import time

port, registry, stalled = int(sys.argv[1]), int(sys.argv[2]), pathlib.Path(sys.argv[3])
first = threading.Lock()


def answers(server, client):
    try:
        while data := server.recv(65536):
            client.sendall(data)
        client.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass


class Client(socketserver.BaseRequestHandler):
    def handle(self):
        with socket.create_connection(("127.0.0.1", registry)) as server:
            threading.Thread(target=answers, args=(server, self.request), daemon=True).start()
            try:
                while data := self.request.recv(65536):
                    if re.match(rb"(PATCH|PUT) /v2/[^ ]+/blobs/uploads/", data) and first.acquire(blocking=False):
                        stalled.touch()
                        # Longer than the three attempts of the test.
                        time.sleep(45)
                        return
                    server.sendall(data)
            except OSError:
                pass


class Proxy(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


Proxy(("127.0.0.1", port), Client).serve_forever()
