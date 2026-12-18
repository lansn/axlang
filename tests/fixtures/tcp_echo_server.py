#!/usr/bin/env python3
"""Local-loopback TCP echo fixture for tests/run/net_socket_test.ax.

Usage:
    python tcp_echo_server.py <port_file> <closed_port_file>

The server binds 127.0.0.1 on an OS-assigned free port, writes it to
<port_file>, and also writes a second bound-but-NOT-listening port to
<closed_port_file> (connecting to it is deterministically refused).
It accepts one connection, reads a request, replies with a fixed payload,
then half-closes so the client's second recv() returns 0 (EOF).

No external network access is required. Standard library only.
"""

import socket
import sys
import time

RESPONSE = b"PONG:AXLANG"


def main():
    if len(sys.argv) != 3:
        print("usage: tcp_echo_server.py <port_file> <closed_port_file>", file=sys.stderr)
        return 2

    port_file, closed_port_file = sys.argv[1], sys.argv[2]

    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    server.settimeout(20)
    port = server.getsockname()[1]

    # Bound but never listen(): any connect() to this port is refused.
    refused = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    refused.bind(("127.0.0.1", 0))
    refused_port = refused.getsockname()[1]

    with open(port_file, "w", encoding="ascii") as f:
        f.write(str(port))
    with open(closed_port_file, "w", encoding="ascii") as f:
        f.write(str(refused_port))

    conn, _ = server.accept()
    conn.settimeout(10)
    conn.recv(1024)
    conn.sendall(RESPONSE)
    conn.shutdown(socket.SHUT_WR)
    # Give the client a moment to observe EOF before the final close.
    time.sleep(0.3)
    conn.close()
    server.close()
    refused.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
