"""Project-local, synthetic loopback SFTP fixture for the Windows acceptance tests."""
import argparse
import base64
import errno
import os
from pathlib import Path
import socket
import threading
import time

import paramiko


class Login(paramiko.ServerInterface):
    def __init__(self, monitor):
        self.monitor = monitor
        self.samples = 0

    def check_channel_exec_request(self, channel, command):
        if not self.monitor:
            return False
        if command.startswith(b"printf 'sftpier-monitor-v1\\n'"):
            self.samples += 1
            n = self.samples
            output = (f"cpu {1000 + 25*n} 0 800 {2000 + 75*n} 0 0 0 0\n"
                      "mem 32768000 22020096\ndisk 524288000 178257920\nup 442800\n")
        elif command.startswith(b"powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand "):
            try:
                script = base64.b64decode(command.split()[-1], validate=True).decode("utf-16le")
            except ValueError:
                return False
            if "'sftpier-monitor-v1'" not in script:
                return False
            output = "cpu 42\r\nmem 16777216 10485760\r\ndisk 512110190592 218862485504\r\nup 19200\r\n"
        else:
            return False

        def reply():
            channel.sendall("sftpier-monitor-v1\n" + output)
            channel.send_exit_status(0)
            channel.shutdown_write()
            channel.close()

        threading.Thread(target=reply, daemon=True).start()
        return True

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


def serve(sock, key, root, monitor):
    # Paramiko only implements server-side group exchange when a moduli file exists.
    with paramiko.Transport(sock, disabled_algorithms={"kex": [
        "diffie-hellman-group-exchange-sha256", "diffie-hellman-group-exchange-sha1",
    ]}) as transport:
        transport.add_server_key(key)
        transport.set_subsystem_handler("sftp", paramiko.SFTPServer, Files, root)
        try:
            transport.start_server(server=Login(monitor))
            while transport.is_active():
                time.sleep(0.2)
        except (EOFError, OSError, paramiko.SSHException):
            pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("base", type=Path)
    parser.add_argument("--monitor", action="store_true", help="serve synthetic monitoring samples")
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
            threading.Thread(target=serve, args=(sock, key, root, options.monitor), daemon=True).start()


if __name__ == "__main__":
    main()
