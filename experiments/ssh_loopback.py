"""Verify real OpenSSH login and SCP in an isolated home. Requires asyncssh."""
import asyncio
import pathlib
import re
import tempfile

import asyncssh

BINARY = pathlib.Path("target/debug/servers").resolve()


async def verify(home):
    remote = home / "remote"
    remote.mkdir()
    key = asyncssh.generate_private_key("ssh-ed25519")
    key.write_private_key(home / "initial")
    (home / "initial").chmod(0o600)
    allowed = [key.convert_to_public()]
    connections = []

    class SFTP(asyncssh.SFTPServer):
        def exit(self):
            self.channel.exit(0)  # scp expects an explicit subsystem exit status

    class Endpoint(asyncssh.SSHServer):
        def connection_made(self, conn):
            connections.append(conn)

        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, supplied):
            return username == "tester" and supplied in allowed

    async def handle(process):
        if "authorized_keys" in process.command:
            public = re.search(r"ssh-ed25519 [A-Za-z0-9+/=]+", process.command)
            assert public
            allowed[:] = [asyncssh.import_public_key(public.group())]
        elif process.command == "uptime":
            process.stdout.write("login-ok\n")
        elif process.command == "echo ok":
            process.stdout.write("ok\n")
        else:
            process.exit(1)
            return
        process.exit(0)

    async def run(*args, data="", ok=True):
        proc = await asyncio.create_subprocess_exec(
            BINARY, *args, cwd=home,
            env={"PATH": f"{home}:/usr/bin:/bin", "HOME": str(home), "NO_COLOR": "1"},
            stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE)
        out, err = await proc.communicate(data.encode())
        if (proc.returncode == 0) != ok:
            raise RuntimeError(f"{args} failed: {err.decode()}")
        return out.decode()

    async with await asyncssh.listen(
        "127.0.0.1", 0, server_factory=Endpoint,
        server_host_keys=[asyncssh.generate_private_key("ssh-ed25519")],
        process_factory=handle,
        sftp_factory=lambda ch: SFTP(ch, chroot=str(remote)),
    ) as server:
        # Route only the client's config and known-host database to the fixture.
        for program in ("ssh", "scp"):
            p = home / program
            p.write_text(f'''#!/bin/sh
for arg do
    if [ "$arg" = "-F" ]; then exec /usr/bin/{program} "$@"; fi
done
exec /usr/bin/{program} -F "$HOME/.ssh/config" -o "UserKnownHostsFile=$HOME/known_hosts" "$@"
''')
            p.chmod(0o700)
        (home / "bootstrap").write_text(f"""Host demo
    HostName 127.0.0.1
    Port {server.get_port()}
    IdentityFile {home}/initial
    UserKnownHostsFile {home}/known_hosts
    IdentitiesOnly yes
""")
        out = await run("add", "--hashed=quantum", data="tester@demo\nbootstrap\n")
        secret = out.split("Post-quantum key: ")[1].strip() + "\n"
        (home / "initial").unlink()
        (home / "bootstrap").unlink()
        assert len(connections) == 1 and allowed != [key.convert_to_public()]
        print("Installed a fresh public key and retired the initial one")
        await run("demo", "uptime", data="wrong\n", ok=False)
        assert len(connections) == 1
        print("Wrong secret opened no network connection")
        assert "login-ok" in await run("demo", "uptime", data=secret)
        assert "online" in await run("test", data=secret)
        print("OpenSSH authentication, remote command and health check succeeded")
        (home / "hello").write_text("transfer\n")
        await run("demo", "send", "hello", "in", "/", data=secret)
        assert (remote / "hello").read_text() == "transfer\n"
        (home / "hello").unlink()
        await run("demo", "get", "/hello", data=secret)
        assert (home / "hello").read_text() == "transfer\n"
        print("SCP upload and download round-tripped")


with tempfile.TemporaryDirectory() as tmp:
    asyncio.run(verify(pathlib.Path(tmp)))
