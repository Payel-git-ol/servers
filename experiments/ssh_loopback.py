"""Verify protected setup, reconnection, updates, deployment and SCP. Requires asyncssh.

Install nix-instantiate to also deploy the Nix examples.
"""
import asyncio
import pathlib
import re
import secrets
import shlex
import shutil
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
    logins = 0
    password = None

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

        def password_auth_supported(self):
            return password is not None

        def validate_password(self, username, supplied):
            return username == "tester" and supplied == password

    async def handle(process):
        nonlocal logins
        if process.command is None:
            logins += 1
            if logins == 1:
                # Drop an authenticated shell without sending an exit status.
                process.channel.get_connection().abort()
                return
            process.stdout.write("reconnected\n")
        elif "authorized_keys" in process.command:
            public = re.search(r"ssh-ed25519 [A-Za-z0-9+/=]+", process.command)
            assert public
            allowed[:] = [asyncssh.import_public_key(public.group())]
        elif process.command == "uptime":
            process.stdout.write("login-ok\n")
        elif process.command == "echo ok":
            process.stdout.write("ok\n")
        elif process.command.startswith("sh -ec ") or process.command == "sh -es":
            # Only the authenticated test client has a key for this fixture.
            script = await process.stdin.read() if process.command == "sh -es" else ""
            shell = await asyncio.create_subprocess_exec(
                *shlex.split(process.command), cwd=remote,
                env={"HOME": str(remote), "PATH": "/usr/bin:/bin"},
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
            out, err = await shell.communicate(script.encode())
            process.stdout.write(out.decode())
            process.stderr.write(err.decode())
            process.exit(shell.returncode)
            return
        else:
            process.exit(1)
            return
        process.exit(0)

    async def run(*args, data="", ok=True, cwd=home):
        env = {"PATH": f"{home}:/usr/bin:/bin", "HOME": str(home), "NO_COLOR": "1"}
        if password is not None:
            env.update(SSH_ASKPASS=str(home / "askpass"), SSH_ASKPASS_REQUIRE="force")
        proc = await asyncio.create_subprocess_exec(
            BINARY, *args, cwd=cwd, env=env,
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
        out = await run("add", "--hashed=quantum", data="tester@demo\nC\nbootstrap\n")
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
        out = await run("demo", data=secret)
        assert logins == 2 and "reconnected\n" in out
        assert out.count("Post-quantum key:") == 1
        print("OpenSSH reconnected after a dropped shell with one unlock")
        (home / "hello").write_text("transfer\n")
        await run("demo", "send", "hello", "in", "/", data=secret)
        assert (remote / "hello").read_text() == "transfer\n"
        (home / "hello").unlink()
        await run("demo", "get", "/hello", data=secret)
        assert (home / "hello").read_text() == "transfer\n"
        print("SCP upload and download round-tripped")

        # An ordinary, manually configured login. The server retires this
        # key during installation, so subsequent deploys must use the new one.
        key.write_private_key(home / "old key")
        (home / "old key").chmod(0o600)
        allowed[:] = [key.convert_to_public()]
        with (home / ".ssh/config").open("a") as config:
            config.write(f"""Host legacy
    HostName 127.0.0.1
    User tester
    Port {server.get_port()}
    IdentityFile "{home}/old key"
    IdentitiesOnly yes
""")
        assert "login-ok" in await run("legacy", "uptime")
        out = await run("legacy", "update", "--hashed=quantum", data="\n")
        secret = out.split("Post-quantum key: ")[1].strip() + "\n"
        assert allowed != [key.convert_to_public()]
        assert (home / "old key").is_file()
        site = remote / "app's directory"
        site.mkdir()
        deploy = home / "release.csd.toml"
        deploy.write_text("""path = "~/app's directory"
commands = ["version=42", "echo $version > release", "cat release"]
""")
        count = len(connections)
        await run("legacy", "deploy", data="wrong\n", ok=False)
        assert len(connections) == count
        assert "42\n" in await run("deploy", data="2\n" + secret)
        assert (site / "release").read_text() == "42\n"
        deploy.write_text(f"""path = "{site}"
commands = ["false", "touch skipped"]
""")
        await run("legacy", "deploy", data=secret, ok=False)
        assert not (site / "skipped").exists()
        print("Updated an existing alias and verified deployment and failure over SSH")

        # A background login normally discards stdin. Deployment must
        # still deliver the script and wait for the remote exit status.
        config = home / ".ssh/config"
        original = config.read_text()
        config.write_text(original.replace("Host legacy\n", """Host legacy
    IgnoreUnknown StdinNull,ForkAfterAuthentication,ExampleOption
    ExampleOption yes
    StdinNull yes
    ForkAfterAuthentication yes
"""))
        app = remote / "workspaces/app"
        (app / "dist").mkdir(parents=True)

        async def verify_example(name):
            project = pathlib.Path("examples", name).resolve()
            (app / "dist/index.html").write_text(name)
            out = await run("legacy", "deploy", data=secret, cwd=project)
            assert "Published public/index.html" in out
            assert (app / "public/index.html").read_text() == name
            (app / "dist/index.html").unlink()
            await run("legacy", "deploy", data=secret, cwd=project, ok=False)
            print(f"Deployed examples/{name} with OpenSSH")

        await verify_example("deploy-files/bash")
        if nix := shutil.which("nix-instantiate"):
            (home / "nix-instantiate").symlink_to(nix)
            await verify_example("deploy-files/nix")
            await verify_example("deploy-nix")
            deploy.write_text("""path = "workspaces/app"
commands = [
    { nix = 'let site = "public"; in "cat ${site}/index.html"' },
]
""")
            assert "deploy-nix" in await run("legacy", "deploy", data=secret)
            print("Verified the published page with inline Nix in TOML")
        config.write_text(original)

        # A password-only client configuration must allow the new public key
        # after the upgrade, even when the old password no longer works.
        with (home / ".ssh/config").open("a") as config:
            config.write(f"""Host password
    HostName 127.0.0.1
    User tester
    Port {server.get_port()}
    PubkeyAuthentication no
    PreferredAuthentications password
""")
        password = secrets.token_hex()
        (home / "askpass").write_text(f"#!/bin/sh\necho {password}\n")
        (home / "askpass").chmod(0o700)
        out = await run("password", "update", "--hashed=quantum", data="\n")
        password = None
        (home / "askpass").unlink()
        secret = out.split("Post-quantum key: ")[1].strip() + "\n"
        assert "login-ok" in await run("password", "uptime", data=secret)
        print("Upgraded password-only SSH settings and connected with the new key")


with tempfile.TemporaryDirectory() as tmp:
    asyncio.run(verify(pathlib.Path(tmp)))
