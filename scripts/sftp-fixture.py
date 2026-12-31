"""Project-local, synthetic loopback SFTP fixture for the Windows acceptance tests."""
import argparse
from contextlib import suppress
import base64
import errno
import os
from pathlib import Path
import shlex
import shutil
import socket
import tarfile
import threading
import time

import paramiko
from cryptography.hazmat.primitives import serialization as keys
from cryptography.hazmat.primitives.asymmetric import ec, ed25519


class Login(paramiko.ServerInterface):
    def __init__(self, root, options):
        self.root = root
        self.tar = options.tar
        self.monitor = options.monitor
        self.options = options
        self.samples = 0
        self.forward = threading.Event()

    def check_channel_pty_request(self, channel, term, width, height, pixelwidth, pixelheight, modes):
        if not self.options.terminal or term != b"xterm-256color":
            return False
        self.size = (height, width)
        return True

    def check_channel_window_change_request(self, channel, width, height, pixelwidth, pixelheight):
        self.size = (height, width)
        return True

    def check_channel_shell_request(self, channel):
        if not self.options.terminal or not hasattr(self, "size"):
            return False
        threading.Thread(target=self.terminal, args=(channel,), daemon=True).start()
        return True

    def terminal(self, channel):
        # Scripted responses only. No input is executed on the test machine.
        prompt = b"\x1b[1;32mfixture\x1b[0m:\x1b[34m~\x1b[0m$ "
        marker = b""
        line = bytearray()
        try:
            channel.sendall(b"\x1b[1mSftPier\x1b[0m  \x1b[36mSSH\x1b[0m\r\n" + prompt)
            while data := channel.recv(8192):
                for ch in data:
                    if ch in (8, 127):
                        if line:
                            line.pop()
                            channel.sendall(b"\b \b")
                    elif ch == 3:
                        line.clear()
                        channel.sendall(b"^C\r\n" + prompt)
                    elif ch == 13:
                        cmd = bytes(line)
                        line.clear()
                        if cmd == b"exit":
                            channel.send_exit_status(1)
                            return
                        if cmd.startswith(b"mark "):
                            marker = cmd[5:]
                        responses = {
                            b"mark": marker or b"unset",
                            b"stty size": ("%d %d" % self.size).encode(),
                            b"pwd": b"/home/fixture",
                            b"ls": "\033[1;34m项目  备份\033[0m  README.txt".encode(),
                            b"colors": (b"\x1b[31mred \x1b[32mgreen \x1b[38;5;130mgold "
                                        b"\x1b[38;2;92;65;165mviolet\x1b[0m "
                                        b"\x1b[4mline\x1b[0m \x1b[7minverse\x1b[0m"),
                        }
                        output = responses.get(cmd, b"")
                        channel.sendall(b"\r\n" + (output + b"\r\n" if output else b"") + prompt)
                    else:
                        line.append(ch)
                        channel.sendall(bytes([ch]))
        except (OSError, EOFError):
            pass
        finally:
            channel.close()

    def archive(self, channel, command):
        # Parse only the client's two fixed forms. Never run a shell in the fixture.
        files = Files(self, self.root)
        status = 1
        try:
            args = shlex.split(command.decode("utf-8"))[1:]
            if args[:3] == ["-xf", "-", "-C"] and len(args) == 4:
                stage = files.local(args[3])
                if not (stage.name.startswith(".sftpier-") and stage.name.endswith(".partial")):
                    return
                time.sleep(self.options.tar_pause)
                with channel.makefile("rb") as stream, tarfile.open(
                        fileobj=ThrottledReader(stream, self.options.tar_rate), mode="r|") as tar:
                    for member in tar:
                        if not (member.isfile() or member.isdir()):
                            return
                        tar.extract(member, stage, filter="data")
                        if self.tar == "fail":
                            return
                    stream.read()
            elif (args[:4] == ["--format=ustar", "-cf", "-", "-C"] and len(args) >= 7
                  and args[5] == "--" and all(name not in ("", ".", "..")
                      and Path(name).name == name for name in args[6:])):
                with channel.makefile("wb") as stream, tarfile.open(
                        fileobj=stream, mode="w|", format=tarfile.USTAR_FORMAT) as tar:
                    for name in args[6:]:
                        tar.add(files.local(args[4] + "/" + name), arcname=name)
            else:
                return
            status = int(self.tar == "fail")
        except (OSError, EOFError, ValueError, tarfile.TarError):
            pass
        finally:
            if not channel.closed:
                channel.send_exit_status(status)
                channel.shutdown_write()
                channel.close()

    def check_channel_exec_request(self, channel, command):
        if not self.options.no_cleanup and command.startswith(b"rm -rf -- "):
            args = shlex.split(command.decode("utf-8"))
            path = Files(self, self.root).local(args[-1])
            if len(args) != 4 or not (path.name.startswith(".sftpier-")
                                     and path.name.endswith(".partial")):
                return False

            def cleanup():
                status = 0
                try:
                    shutil.rmtree(path)
                except FileNotFoundError:
                    pass
                except OSError:
                    status = 1
                channel.send_exit_status(status)
                channel.shutdown_write()
                channel.close()

            threading.Thread(target=cleanup, daemon=True).start()
            return True
        if self.tar and command.startswith((b"tar ", b"tar.exe ")):
            threading.Thread(target=self.archive, args=(channel, command), daemon=True).start()
            return True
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
        return "publickey,password"

    def check_auth_publickey(self, username, key):
        return (paramiko.AUTH_SUCCESSFUL
                if username == "fixture" and key in self.options.client_keys
                else paramiko.AUTH_FAILED)

    def check_auth_password(self, username, password):
        if self.options.login_delay:
            time.sleep(self.options.login_delay)
        return (paramiko.AUTH_SUCCESSFUL
                if (username, password) == ("fixture", "loopback-fixture")
                else paramiko.AUTH_FAILED)

    def check_channel_direct_tcpip_request(self, chanid, origin, destination):
        # These synthetic names are resolvable only by the loopback jump fixture.
        if self.options.jump and destination in (
                ("jump.internal", 2222), ("target.internal", 2200)):
            self.forward.set()
            return paramiko.OPEN_SUCCEEDED
        return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED

    def check_channel_request(self, kind, channel_id):
        return (paramiko.OPEN_SUCCEEDED if kind == "session"
                else paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED)


class Files(paramiko.SFTPServerInterface):
    def __init__(self, server, root):
        super().__init__(server)
        self.root = root
        self.options = server.options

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
        if self.options.remove_delay:
            time.sleep(self.options.remove_delay)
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


class ThrottledReader:
    def __init__(self, stream, rate):
        self.stream = stream
        self.rate = rate

    def read(self, size):
        data = self.stream.read(size)
        if self.rate:
            time.sleep(len(data) / self.rate)
        return data


for name in ("list_folder", "stat", "lstat", "open", "mkdir", "rmdir", "remove",
             "rename", "posix_rename", "chattr"):
    setattr(Files, name, sftp_status(getattr(Files, name)))


def bridge(source, dest):
    try:
        while data := source.recv(32768):
            dest.sendall(data)
    except (EOFError, OSError):
        pass
    finally:
        for stream in (source, dest):
            with suppress(EOFError, OSError):
                stream.close()


def serve(sock, key, root, options):
    # Paramiko only implements server-side group exchange when a moduli file exists.
    with paramiko.Transport(sock, disabled_algorithms={"kex": [
        "diffie-hellman-group-exchange-sha256", "diffie-hellman-group-exchange-sha1",
    ]}) as transport:
        transport.add_server_key(key)
        transport.set_subsystem_handler("sftp", paramiko.SFTPServer, Files, root)
        try:
            login = Login(root, options)
            transport.start_server(server=login)
            while transport.is_active():
                if login.forward.wait(0.1):
                    channel = transport.accept(3)
                    if channel is None:
                        break
                    with socket.create_connection(("127.0.0.1", options.port)) as dest:
                        threading.Thread(target=bridge, args=(channel, dest), daemon=True).start()
                        bridge(dest, channel)
                    break
        except (EOFError, OSError, paramiko.SSHException):
            pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("base", type=Path)
    parser.add_argument("--managed", action="store_true", help="exit on the runner's stop file")
    parser.add_argument("--login-delay", type=float, default=0, help="delay password authentication")
    parser.add_argument("--jump", action="store_true", help="forward synthetic hosts to this fixture only")
    parser.add_argument("--monitor", action="store_true", help="serve synthetic monitoring samples")
    parser.add_argument("--long-list", action="store_true", help="populate a scrollable directory")
    parser.add_argument("--terminal", action="store_true", help="serve a synthetic interactive PTY")
    parser.add_argument("--tar", choices=["ok", "fail"], help="simulate tar streaming or partial failure")
    parser.add_argument("--tar-pause", type=float, default=0, help="pause before unpacking")
    parser.add_argument("--tar-rate", type=int, default=0, help="cap unpacking input in bytes per second")
    parser.add_argument("--no-cleanup", action="store_true", help="disable cleanup through exec")
    parser.add_argument("--remove-delay", type=float, default=0, help="delay each SFTP unlink")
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
    if options.long_list:
        for i in range(60):
            (root / f"数据表-{i:02}.csv").write_bytes(b"row\n" * i)
    rsa = paramiko.RSAKey.generate(2048)
    rsa.write_private_key_file(str(options.base / "fixture.pem"))
    (options.base / "pkcs8.pem").write_bytes(rsa.key.private_bytes(
        keys.Encoding.PEM, keys.PrivateFormat.PKCS8, keys.NoEncryption()))
    options.client_keys = []
    for name, key in [
        ("rsa", rsa.key),
        ("ed25519", ed25519.Ed25519PrivateKey.generate()),
        ("ecdsa", ec.generate_private_key(ec.SECP256R1())),
        ("ecdsa384", ec.generate_private_key(ec.SECP384R1())),
        ("ecdsa521", ec.generate_private_key(ec.SECP521R1())),
    ]:
        path = options.base / ("id_" + name)
        path.write_bytes(key.private_bytes(keys.Encoding.PEM, keys.PrivateFormat.OpenSSH, keys.NoEncryption()))
        options.client_keys.append(paramiko.PKey.from_path(path))
    key = paramiko.RSAKey.generate(2048)
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        options.port = listener.getsockname()[1]
        # Publish only a complete port number to test runners and capture scripts.
        pending = options.base / "port.pending"
        pending.write_text(str(options.port), encoding="ascii")
        pending.replace(options.base / "port")
        if options.managed:
            listener.settimeout(0.25)
        while not options.managed or not (options.base / "stop").exists():
            try:
                sock, _ = listener.accept()
            except socket.timeout:
                continue
            threading.Thread(target=serve, args=(sock, key, root, options), daemon=True).start()


if __name__ == "__main__":
    main()
