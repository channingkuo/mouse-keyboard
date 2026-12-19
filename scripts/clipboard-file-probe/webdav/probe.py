"""Read-only Finder copy probe with an independently logged loopback data source."""

import argparse
import http.server
import re
import select
import socket
import socketserver
import time
import urllib.parse
import xml.etree.ElementTree as xml

NAME = "Probe-128MiB.bin"
SIZE = 128 * 1024 * 1024
CHUNK = b"S" * (64 * 1024)
STAMP = "Wed, 16 Dec 2026 00:00:00 GMT"
HOST = "127.0.0.1"


def log(message):
    print(f"{time.monotonic():.3f} {message}", flush=True)


class Source(socketserver.StreamRequestHandler):
    def handle(self):
        self.request.settimeout(2)
        try:
            offset, length = map(int, self.rfile.readline(64).split())
        except (ValueError, TimeoutError):
            return
        if offset < 0 or not 0 < length <= SIZE - offset:
            return
        log(f"source start offset={offset} length={length}")
        sent = 0
        try:
            while sent < length:
                # The peer closes this connection even when its HTTP client
                # cancels while waiting for the next source chunk.
                readable, _, _ = select.select([self.request], [], [], 0.025)
                if readable and not self.request.recv(1, socket.MSG_PEEK):
                    break
                chunk = CHUNK[: min(len(CHUNK), length - sent)]
                self.request.sendall(chunk)
                sent += len(chunk)
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass
        outcome = "complete" if sent == length else "cancel"
        log(f"source {outcome} offset={offset} sent={sent}/{length}")


class SourceServer(socketserver.ThreadingTCPServer):
    daemon_threads = True


def multistatus(is_collection, include_child):
    def add(parent, name, value=None):
        result = xml.SubElement(parent, "{DAV:}" + name)
        result.text = value
        return result

    root = xml.Element("{DAV:}multistatus")
    for directory in ([True, False] if include_child else [is_collection]):
        response = add(root, "response")
        add(response, "href", "/" if directory else "/" + NAME)
        propstat = add(response, "propstat")
        properties = add(propstat, "prop")
        resource_type = add(properties, "resourcetype")
        if directory:
            add(resource_type, "collection")
        add(properties, "getcontentlength", str(0 if directory else SIZE))
        add(properties, "getlastmodified", STAMP)
        add(properties, "creationdate", "2026-12-16T00:00:00Z")
        add(properties, "getetag", '"probe-1"')
        add(properties, "displayname", "ClipboardProbe" if directory else NAME)
        add(propstat, "status", "HTTP/1.1 200 OK")
    return xml.tostring(root, encoding="utf-8", xml_declaration=True)


class WebDAV(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    @property
    def resource(self):
        return urllib.parse.unquote(urllib.parse.urlparse(self.path).path)

    def log_request(self, code="-", size="-"):
        pass

    def reply(self, code, body=b"", **headers):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        for key, value in headers.items():
            self.send_header(key.replace("_", "-"), value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_OPTIONS(self):
        self.reply(200, DAV="1", Allow="OPTIONS, PROPFIND, GET, HEAD")

    def do_PROPFIND(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.resource not in ("/", "/" + NAME):
            self.reply(404)
            return
        directory = self.resource == "/"
        children = directory and self.headers.get("Depth") != "0"
        self.reply(207, multistatus(directory, children), Content_Type="application/xml")

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        if self.resource != "/" + NAME:
            self.reply(404)
            return
        requested = self.headers.get("Range")
        offset, end = 0, SIZE - 1
        if requested:
            match = re.fullmatch(r"bytes=(\d+)-(\d*)", requested)
            if not match:
                self.reply(416, Content_Range=f"bytes */{SIZE}")
                return
            offset = int(match[1])
            if match[2]:
                end = min(end, int(match[2]))
            if offset > end:
                self.reply(416, Content_Range=f"bytes */{SIZE}")
                return

        length = end - offset + 1
        self.send_response(206 if requested else 200)
        if requested:
            self.send_header("Content-Range", f"bytes {offset}-{end}/{SIZE}")
        self.send_header("Content-Length", str(length))
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Last-Modified", STAMP)
        self.send_header("ETag", '"probe-1"')
        self.send_header("Connection", "close")
        self.close_connection = True
        self.end_headers()
        if self.command == "GET":
            self.stream_from_source(offset, length)

    def stream_from_source(self, offset, length):
        sent = 0
        self.connection.settimeout(2)
        try:
            with socket.create_connection((HOST, self.server.source_port), timeout=2) as source:
                source.sendall(f"{offset} {length}\n".encode("ascii"))
                while sent < length:
                    readable, _, _ = select.select([self.connection, source], [], [], 5)
                    if self.connection in readable:
                        # Closing this connection's upstream socket also stops
                        # a source that has not returned its first byte yet.
                        break
                    if source not in readable:
                        break
                    data = source.recv(min(len(CHUNK), length - sent))
                    if not data:
                        break
                    self.wfile.write(data)
                    sent += len(data)
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass
        outcome = "complete" if sent == length else "stopped"
        log(f"webdav {outcome} offset={offset} sent={sent}/{length}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("source", "webdav"))
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--source-port", type=int)
    args = parser.parse_args()
    if args.mode == "source":
        server = SourceServer((HOST, args.port), Source)
    else:
        if not args.source_port:
            parser.error("webdav requires --source-port")
        server = http.server.ThreadingHTTPServer((HOST, args.port), WebDAV)
        server.source_port = args.source_port
    with server:
        log(f"{args.mode} PORT={server.server_address[1]}")
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
