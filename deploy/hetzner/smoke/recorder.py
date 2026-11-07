# healthchecks.io for smoke.sh: answers every ping OK and prints its
# method and path, which `docker logs` then shows.
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Ping(BaseHTTPRequestHandler):
    def answer(self):
        length = int(self.headers.get("content-length") or 0)
        if length:
            self.rfile.read(length)
        print(f"PING {self.command} {self.path}", flush=True)
        self.send_response(200)
        self.send_header("content-type", "text/plain")
        self.end_headers()
        self.wfile.write(b"OK")

    do_GET = do_POST = do_HEAD = answer

    def log_message(self, *args):
        pass


ThreadingHTTPServer(("0.0.0.0", 8000), Ping).serve_forever()
