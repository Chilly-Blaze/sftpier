"""Project-local, synthetic loopback SFTP fixture for the Windows acceptance tests."""
import argparse
import errno
import os
from pathlib import Path
import socket
import threading
import time

import paramiko


class Login(paramiko.ServerInterface):
    def get_allowed_auths(self, username):
        return "password"

    def check_auth_password(self, username, password):
        return (paramiko.AUTH_SUCCESSFUL
                if (username, password) == ("fixture", "loopback-fixture")
                else paramiko.AUTH_FAILED)

    def check_channel_request(self, kind, channel_id):
        return (paramiko.OPEN_SUCCEEDED if kind == "session"
                else paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED)


class Files(paramiko.SFTPServerInterface):
    def __init__(self, server, root):
        super().__init__(server)
        self.root = root

    def local(self, path):
        parts = self.canonicalize(path).strip("/").split("/")
        if any("\\" in part or ":" in part for part in parts):
            raise OSError(errno.EACCES, path)
        result = self.root.joinpath(*parts).resolve()
        if not result.is_relative_to(self.root):
            raise OSError(errno.EACCES, path)
        return result

    def list_folder(self, path):
        return [paramiko.SFTPAttributes.from_stat(p.stat(), p.name)
                for p in self.local(path).iterdir()]

    def stat(self, path):
        return paramiko.SFTPAttributes.from_stat(self.local(path).stat())

    lstat = stat

    def open(self, path, flags, attr):
        flags |= os.O_BINARY
        fd = os.open(self.local(path), flags, 0o600)
        mode = "r+b" if flags & os.O_RDWR else "wb" if flags & os.O_WRONLY else "rb"
        file = os.fdopen(fd, mode)
        handle = paramiko.SFTPHandle(flags)
        handle.readfile = handle.writefile = file
        return handle

    def mkdir(self, path, attr):
        self.local(path).mkdir()
        return paramiko.SFTP_OK

    def rmdir(self, path):
        self.local(path).rmdir()
        return paramiko.SFTP_OK

    def remove(self, path):
        self.local(path).unlink()
        return paramiko.SFTP_OK

    def rename(self, source, target):
        self.local(source).rename(self.local(target))
        return paramiko.SFTP_OK

    def posix_rename(self, source, target):
        self.local(source).replace(self.local(target))
        return paramiko.SFTP_OK

    def chattr(self, path, attrs):
        paramiko.SFTPServer.set_file_attr(self.local(path), attrs)
        return paramiko.SFTP_OK


def sftp_status(method):
    def invoke(*args):
        try:
            return method(*args)
        except OSError as error:
            return paramiko.SFTPServer.convert_errno(error.errno)
    return invoke


for name in ("list_folder", "stat", "lstat", "open", "mkdir", "rmdir", "remove",
             "rename", "posix_rename", "chattr"):
    setattr(Files, name, sftp_status(getattr(Files, name)))


def serve(sock, key, root):
    # Paramiko only implements server-side group exchange when a moduli file exists.
    with paramiko.Transport(sock, disabled_algorithms={"kex": [
        "diffie-hellman-group-exchange-sha256", "diffie-hellman-group-exchange-sha1",
    ]}) as transport:
        transport.add_server_key(key)
        transport.set_subsystem_handler("sftp", paramiko.SFTPServer, Files, root)
        try:
            transport.start_server(server=Login())
            while transport.is_active():
                time.sleep(0.2)
        except (EOFError, OSError, paramiko.SSHException):
            pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("base", type=Path)
    options = parser.parse_args()
    root = (options.base / "remote").resolve()
    (root / "项目").mkdir(parents=True, exist_ok=True)
    (root / "备份").mkdir(exist_ok=True)
    (root / "项目" / "notes.txt").write_text("Nested file\n", encoding="utf-8")
    (root / "README.txt").write_bytes(b"SftPier loopback\n")
    (root / "SftPier-verify-edit.txt").write_bytes(b"SftPier editor acceptance")
    (root / "settings.json").write_text('{"test": true}\n', encoding="utf-8")
    (root / "report.csv").write_text("item,amount\nOne,1\n", encoding="utf-8")
    (root / "archive.bin").write_bytes(bytes(range(256)) * 64)
    key = paramiko.RSAKey.generate(2048)
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        (options.base / "port").write_text(str(listener.getsockname()[1]), encoding="ascii")
        while True:
            sock, _ = listener.accept()
            threading.Thread(target=serve, args=(sock, key, root), daemon=True).start()


if __name__ == "__main__":
    main()
