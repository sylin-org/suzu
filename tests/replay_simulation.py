"""Replay Suzu's actual legacy and negotiated host output against desktop suzu_core."""
import subprocess
import sys
import tempfile
from pathlib import Path


def replay(host: Path, core: Path):
    wire = subprocess.check_output(
        [str(host.resolve()), "validate", "devices", "--firmware-src", "firmware", "--simulate"],
        encoding="utf-8",
    )
    profiles = {}
    paths = []
    with tempfile.TemporaryDirectory() as tmp:
        for block in wire.split("--- simulated wire transcript for ")[1:]:
            board = block.split()[0]
            lines = block.splitlines()
            start = next(i for i, line in enumerate(lines) if line.startswith("hi "))
            modern = "counted=1" in lines[start]
            profiles.setdefault(board, []).append(modern)
            stream = lines[start + 1:lines.index("bye", start) + 1]
            assert stream[0].startswith("snap ") == modern
            if modern:
                assert int(stream[0].split()[1]) == sum(x.startswith("row ") for x in stream)
            assert sum(cmd.startswith(("evt ", "evtms ")) for cmd in stream) == 1
            actions = []
            elapsed = 0
            for tick, cmd in enumerate(stream, 100):
                tick = tick * 10 + elapsed
                actions.append(f"rx {tick} {cmd}")
                if cmd == "end":
                    actions += ["expect in_snap false", "expect metric sys.cpu 42"]
                    if modern:
                        actions += [f"rx {tick+1} snap 2", f"rx {tick+2} row sys.cpu 77", f"rx {tick+3} end",
                                    "expect metric sys.cpu 42"]
                if cmd.startswith(("evt ", "evtms ")):
                    assert cmd.startswith("evtms ") == modern
                    actions += ["expect metric sys.cpu 94", "expect missing progress.pct",
                                "expect overlay warn backup Archive drive full"]
                    if modern:
                        assert 0 < int(cmd.split()[1]) <= 6000
                    elapsed = int(cmd.split()[1]) if modern else 6000
                    actions += [f"tick {tick + elapsed - 1}", "expect overlay warn backup Archive drive full",
                                f"tick {tick + elapsed}", "expect overlay none"]
                if cmd == "bye":
                    actions += ["expect overlay none", "expect missing sys.cpu"]
            path = Path(tmp) / f"{board}-{int(modern)}.txt"
            path.write_text("\n".join(actions) + "\n", encoding="utf-8")
            paths.append(path)
        assert set(profiles) == {p.parent.name for p in Path("devices").glob("*/board.toml")}
        assert all(modes == [False, True] for modes in profiles.values())
        subprocess.run([str(core.resolve()), *paths], check=True)


if __name__ == "__main__":
    replay(Path(sys.argv[1]), Path(sys.argv[2]))
