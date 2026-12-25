"""Check full conversion with one packaged model. Run once per tier with -- BIN ibus-stdio --user-config ..."""
import sys
from time import sleep

from engine_probe import engine, require
from typing_bench import require_raw, reset, settle

CASES = {
    "yumeno": "夢の", "akino": "秋の", "makurano": "枕の", "hanano": "花の",
    "yume": "夢", "yumenonaka": "夢の中", "ato": "あと", "ato,": "あと、",
    "dou": "どう", "dou?": "どう？", "doudesuka": "どうですか", "inu": "犬",
    "sonoato": "その後", "doui": "同意", "kono": "この", "demo": "でも", "mou": "もう",
    "shiryoukana": "資料かな", "shiryoukamo": "資料かも", "shiryoukamo?": "資料かも？",
    "kaigidane": "会議だね", "kaigiyone": "会議よね", "senseigata": "先生方",
    "oshiekata": "教え方", "shigotononaka": "仕事の中", "eigakamo": "映画化も",
}
SHORT = {
    "yume": "ゆめ", "ato": "あと", "dou": "どう", "inu": "いぬ", "kono": "この",
    "demo": "でも", "mou": "もう", "nee": "ねえ",
}


def check(command):
    errors = []

    def expect(keys, phase, actual, expected):
        if actual != expected:
            errors.append(f"{keys} {phase}: got {actual!r}, expected {expected!r}")

    live_cases = {**CASES, **SHORT}
    with engine(command, config={"live_conversion_enabled": True}) as client:
        for keys, expected in live_cases.items():
            reset(client, "")
            client.type_text(keys)
            expect(keys, "immediate Enter", client.key("enter")["commit_text"], expected)

    for live in (False, True):
        with engine(command, config={"live_conversion_enabled": live}) as client:
            for keys, expected in (live_cases if live else CASES).items():
                reset(client, "")
                action = client.type_text(keys)
                if live:
                    if keys in SHORT:
                        require_raw(action, expected)
                        sleep(.120)  # Wait past the display hold even when there is no timer to poll.
                    expect(keys, "live", settle(client, action)["preedit"]["text"], expected)
                    expect(keys, "Enter", client.key("enter")["commit_text"], expected)
                else:
                    choices = client.key("space")["lookup"]["candidates"]
                    expect(keys, "Space", choices[:1], [expected])
                    expect(keys, "Space Enter", client.key("enter")["commit_text"], expected)
                    alternate = {"ato": "後", "dou": "同", "yumeno": "夢野"}.get(keys)
                    if alternate and alternate not in choices:
                        errors.append(f"{keys} missing {alternate} among {choices}")
            if live:
                for prefix, suffix, raw in [("yume", "no", "ゆめの"), ("dou", "?", "どう？")]:
                    reset(client, "")
                    require_raw(client.type_text(prefix), SHORT[prefix])
                    action = client.type_text(suffix)
                    expected = CASES[prefix + suffix]
                    expect(prefix, f"append {suffix}", action["preedit"]["text"], raw)
                    settled = settle(client, action)
                    expect(prefix + suffix, "phase", settled["lookup"]["phase"], "live_conversion")
                    expect(prefix + suffix, "settled", settled["preedit"]["text"], expected)
            else:
                reset(client, "")
                client.type_text("yumeno")
                expect("yumeno", "normal Enter", client.key("enter")["commit_text"], "ゆめの")
    words = [("yumeno", "ゆめの", "夢"), ("ato", "あと", "後"), ("dou", "どう", "同"),
             ("shiryoukamo", "しりょうかも", "資料化も")]
    entries = [dict(reading=r, surface=s, group="テスト") for _, r, s in words]
    with engine(command, config={"live_conversion_enabled": True, "user_dictionary": entries}) as client:
        for keys, reading, expected in words:
            reset(client, "")
            action = client.type_text(keys)
            if len(reading) < 3:
                require_raw(action, reading)
                expect(keys, "registered raw Enter", client.key("enter")["commit_text"], reading)
                reset(client, "")
                require_raw(client.type_text(keys), reading)
            else:
                expect(keys, "registered preview", settle(client, action)["preedit"]["text"], expected)
            expect(keys, "registered Space", client.key("space")["lookup"]["candidates"][0], expected)
            expect(keys, "registered Enter", client.key("enter")["commit_text"], expected)
    require(not errors, "Check full-conversion ranking and live reuse:\n" + "\n".join(errors))
    print(f"PASS: {len(live_cases)} live readings, {len(CASES)} Space conversions, suffixes and alternatives")


if __name__ == "__main__":
    if sys.argv[1:2] != ["--"] or "--user-config" not in sys.argv:
        sys.exit(__doc__)
    check(sys.argv[2:])
