"""Check full conversion with one packaged model. Run once per tier with -- BIN ibus-stdio --user-config ..."""
import sys

from engine_probe import engine, require
from typing_bench import reset, settle

CASES = {
    "yumeno": "夢の", "akino": "秋の", "makurano": "枕の", "hanano": "花の",
    "yume": "夢", "yumenonaka": "夢の中", "ato": "あと", "ato,": "あと、",
    "dou": "どう", "dou?": "どう？", "doudesuka": "どうですか", "inu": "犬",
    "sonoato": "その後", "doui": "同意", "kono": "この", "demo": "でも", "mou": "もう",
    "shiryoukana": "資料かな", "shiryoukamo": "資料かも", "shiryoukamo?": "資料かも？",
    "kaigidane": "会議だね", "kaigiyone": "会議よね", "senseigata": "先生方",
    "oshiekata": "教え方", "shigotononaka": "仕事の中", "eigakamo": "映画化も",
}


def check(command):
    errors = []

    def expect(keys, phase, actual, expected):
        if actual != expected:
            errors.append(f"{keys} {phase}: got {actual!r}, expected {expected!r}")

    with engine(command, config={"live_conversion_enabled": True}) as client:
        for keys, expected in CASES.items():
            reset(client, "")
            client.type_text(keys)
            expect(keys, "immediate Enter", client.key("enter")["commit_text"], expected)

    for live in (False, True):
        with engine(command, config={"live_conversion_enabled": live}) as client:
            for keys, expected in CASES.items():
                reset(client, "")
                action = client.type_text(keys)
                if live:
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
                for prefix, suffix in [("yume", "no"), ("dou", "?")]:
                    reset(client, "")
                    settle(client, client.type_text(prefix))
                    action = client.type_text(suffix)
                    expected = CASES[prefix + suffix]
                    expect(prefix, f"append {suffix}", action["preedit"]["text"], expected)
                    expect(prefix, "settled", settle(client, action)["preedit"]["text"], expected)
            else:
                reset(client, "")
                client.type_text("yumeno")
                expect("yumeno", "normal Enter", client.key("enter")["commit_text"], "ゆめの")
    words = [("yumeno", "ゆめの", "夢"), ("ato", "あと", "後"), ("dou", "どう", "同"),
             ("shiryoukamo", "しりょうかも", "資料化も")]
    entries = [dict(reading=r, surface=s, group="テスト") for _, r, s in words]
    with engine(command, config={"live_conversion_enabled": True, "user_dictionary": entries}) as client:
        for keys, _, expected in words:
            reset(client, "")
            action = client.type_text(keys)
            expect(keys, "registered preview", settle(client, action)["preedit"]["text"], expected)
            expect(keys, "registered Space", client.key("space")["lookup"]["candidates"][0], expected)
            expect(keys, "registered Enter", client.key("enter")["commit_text"], expected)
    require(not errors, "Check full-conversion ranking and live reuse:\n" + "\n".join(errors))
    print(f"PASS: {len(CASES)} readings, immediate and settled conversion, suffixes and alternatives")


if __name__ == "__main__":
    if sys.argv[1:2] != ["--"] or "--user-config" not in sys.argv:
        sys.exit(__doc__)
    check(sys.argv[2:])
