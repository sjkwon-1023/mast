#!/usr/bin/env python3
"""mast layout / open / diff / read 및 전송 확인 명령을 실행 중인 앱에 요청한다.

성공은 result JSON 한 줄(stdout)이다. 예외는 read 다: 화면 줄을 줄마다 LF 를 붙여 그대로 쓰고 JSON 으로 감싸지 않는다.
실패는 {"error":{"code","message"}} 한 줄(stderr)이고 종료 코드 1이다.
사용법 오류는 요청을 보내지 않고 종료 코드 2로 끝난다. 전송은 mast-browser.py 의 OSC 질의 채널을 그대로 쓴다.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import sys
import time

MAX_REPLY = 1024 * 1024
# mast-browser.py 의 _query_once 가 이 문구로 회신 크기 초과를 알린다. 같은 문구일 때만 too_large 로 바꾼다.
TOO_LARGE_REPLY = "presentation reply exceeds 1 MiB"
TOO_LARGE_READ_REPLY = "read reply exceeds 1 MiB"
DEADLINE_SECONDS = 20
MAX_ID = 2 ** 53 - 1
TIMEOUT_MESSAGE = (
    f"Mast did not reply within {DEADLINE_SECONDS} s. Likely causes: not inside mast; "
    "the app is an older version; too many requests in flight. "
    "The request may already have taken effect, so check with 'mast layout' or 'mast ls' before retrying."
)
# read 는 상태를 바꾸지 않으므로 "이미 반영됐을 수 있다"는 안내를 쓰지 않는다.
READ_TIMEOUT_MESSAGE = (
    f"Mast did not reply within {DEADLINE_SECONDS} s. Likely causes: not inside mast; "
    "the app is an older version; too many requests in flight. Nothing was read; retry."
)
READ_LINES_DEFAULT = 100
READ_LINES_MAX = 1000
DELIVERY_ACTIONS = ("send", "receipt", "ack")
DELIVERY_DEADLINE = 6


def load_browser():
    spec = importlib.util.spec_from_file_location("mast_browser", Path(__file__).resolve().parent / "mast-browser.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


browser = load_browser()
ReplyError = browser.ReplyError


def pane_id(value):
    # `#` 과 부호는 받지 않는다. 상한은 앱의 JSON 수치가 정확히 왕복하는 2^53-1 이다.
    if re.fullmatch(r"[0-9]{1,16}", value) and 0 < int(value) <= MAX_ID:
        return int(value)
    raise argparse.ArgumentTypeError("must be a positive integer")


def line_count(value):
    if re.fullmatch(r"[0-9]{1,4}", value) and 1 <= int(value) <= READ_LINES_MAX:
        return int(value)
    raise argparse.ArgumentTypeError(f"must be an integer from 1 to {READ_LINES_MAX}")


def delivery_args(argv):
    action = argv[0]
    parser = argparse.ArgumentParser(prog=f"mast {action}", allow_abbrev=False)
    if action == "send":
        parser.add_argument("--receipt", required=True, action="store_true", help="include a request ID and reply instructions")
        parser.add_argument("target")
        parser.add_argument("text", nargs=argparse.REMAINDER, help="one-line agent task")
    elif action == "ack":
        parser.add_argument("id")
        parser.add_argument("reply", nargs=argparse.REMAINDER)
    else:
        parser.add_argument("id", nargs="?")
    args = parser.parse_args(argv[1:])
    if action != "send" and args.id is not None and not re.fullmatch("[0-9a-f]{12}", args.id):
        parser.error("request ID must be 12 lowercase hexadecimal digits")

    def check_line(value, limit):
        if re.search(r"[\x00-\x1f\x7f-\x9f]", value) or len(value.encode("utf-8")) > limit:
            parser.error(f"expected a single line without control characters, at most {limit} UTF-8 bytes")

    if action == "send":
        check_line(args.target, 32768)
        if not args.target.strip() or ";" in args.target or (args.target.startswith("#") and not re.fullmatch("#[0-9]+", args.target)):
            parser.error("expected a tab title or '#<id>'")
        args.text = " ".join(args.text)
        if not args.text.strip():
            parser.error("a task is required")
        check_line(args.text, 24 * 1024)
        args.id = os.urandom(6).hex()
    elif action == "ack":
        args.reply = " ".join(args.reply)
        check_line(args.reply, 1024)
    args.action = action
    return args


def parse_args(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if argv and argv[0] in DELIVERY_ACTIONS:
        return delivery_args(argv)
    root = argparse.ArgumentParser(prog="mast")
    sub = root.add_subparsers(dest="action", required=True, metavar="{layout,open,diff,read}")
    sub.add_parser("layout", usage="mast layout")
    subparsers = {
        "open": sub.add_parser("open", usage="mast open [--pane ID | --split ID right|down] [--] <path>"),
        "diff": sub.add_parser("diff", usage="mast diff [--pane ID | --split ID right|down] [--] [path]"),
        "read": sub.add_parser("read", usage="mast read [--lines N] <target>"),
    }
    for name in ("open", "diff"):
        parser = subparsers[name]
        group = parser.add_mutually_exclusive_group()
        group.add_argument("--pane", type=pane_id, metavar="ID")
        group.add_argument("--split", nargs=2, metavar=("ID", "right|down"))
        parser.add_argument("path", nargs=None if name == "open" else "?")
    subparsers["read"].add_argument("--lines", type=line_count, default=READ_LINES_DEFAULT, metavar="N")
    subparsers["read"].add_argument("target")
    args = root.parse_args(argv)
    if args.action == "layout":
        return args
    parser = subparsers[args.action]
    if args.action == "read":
        # 빈 target 은 서버도 거부하지만, 요청을 보내기 전에 사용법 오류로 끝낸다.
        if args.target.strip() == "":
            parser.error("target must not be empty")
        return args
    if args.split is not None:
        number, direction = args.split
        if direction not in ("right", "down"):
            parser.error("direction must be right or down")
        try:
            args.split = (pane_id(number), direction)
        except argparse.ArgumentTypeError as error:
            parser.error(f"argument --split: {error}")
    if args.path == "":
        parser.error("path must not be empty")
    return args


def make_request(args):
    if args.action == "send":
        return {"action": "send", "id": args.id, "target": args.target, "text": args.text}
    if args.action == "receipt":
        return {"action": "receipt", "id": args.id}
    if args.action == "ack":
        return {"action": "ack", "id": args.id, "reply": args.reply}
    if args.action == "layout":
        return {"action": "layout"}
    if args.action == "read":
        return {"target": args.target, "lines": args.lines}
    # 셸을 거치지 않고 호출 cwd 기준 절대 경로를 만든다. 존재 여부와 종류는 서버가 판정한다.
    path = os.getcwd() if args.path is None else os.path.realpath(args.path)
    request = {"action": args.action, "path": path}
    if args.pane is not None:
        request["placement"] = {"pane": args.pane}
    elif args.split is not None:
        request["placement"] = {"split": {"pane": args.split[0], "direction": args.split[1]}}
    return request


def query(request, kind="presentation"):
    deadline = DELIVERY_DEADLINE if kind == "delivery" else DEADLINE_SECONDS
    return browser._query_once(
        request, time.monotonic() + deadline, kind=kind, max_reply=MAX_REPLY
    )


def fail(error):
    print(json.dumps({"error": error}, ensure_ascii=False), file=sys.stderr)
    return 1


def write_read_lines(data):
    # 텍스트 래퍼를 거치지 않고 바이트로 쓴다. 로캘이 UTF-8 이 아니어도 한글 줄이 UnicodeEncodeError 로 죽지 않는다.
    try:
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
    except BrokenPipeError:
        # 받는 쪽이 먼저 닫았다(예: head). 종료 때 남은 출력을 다시 flush 하다 실패하지 않도록 표준 출력을 버리는 곳으로 돌린다.
        devnull = os.open(os.devnull, os.O_WRONLY)
        os.dup2(devnull, sys.stdout.fileno())
        os.close(devnull)
    except OSError as error:
        return fail({"code": "io_error", "message": str(error)})
    return 0


def delivery(args):
    request = make_request(args)
    if len(json.dumps(request, ensure_ascii=False).encode("utf-8")) > 32768:
        return fail({"code": "too_large", "message": "Encoded request exceeds 32 KiB"})
    try:
        result = query(request, kind="delivery")
        if args.id is None:
            if not isinstance(result["receipts"], list):
                raise ValueError("invalid receipt list")
        elif result["id"] != args.id or result["delivery"] not in ("sending", "written", "unconfirmed"):
            raise ValueError("invalid receipt")
        elif args.action == "send" and result["delivery"] != "written":
            raise ValueError("input was not confirmed")
        elif args.action == "ack" and result["acknowledged"] is not True:
            raise ValueError("reply was not confirmed")
    except ReplyError as error:
        return fail({**error.error, "id": args.id})
    except (TimeoutError, OSError, ValueError, KeyError, TypeError) as error:
        message = str(error)
        if args.action in ("send", "ack"):
            message += f". Unconfirmed. Check 'mast receipt {args.id}' before retrying."
        return fail({"code": "timeout" if isinstance(error, TimeoutError) else "io_error", "id": args.id, "message": message})
    print(json.dumps(result, ensure_ascii=False))
    return 0


def main(argv=None):
    args = parse_args(argv)
    if args.action in DELIVERY_ACTIONS:
        return delivery(args)
    reading = args.action == "read"
    kind = "read" if reading else "presentation"
    try:
        result = query(make_request(args), kind=kind)
        # 화면 줄은 JSON 으로 감싸지 않고 줄마다 LF 를 붙인 UTF-8 바이트다. 줄이 없으면 빈 바이트열이다.
        data = "".join(line + "\n" for line in result["lines"]).encode("utf-8") if reading else None
    except ReplyError as error:
        return fail(error.error)
    except TimeoutError:
        return fail({"code": "timeout", "message": READ_TIMEOUT_MESSAGE if reading else TIMEOUT_MESSAGE})
    except OSError as error:
        return fail({"code": "io_error", "message": str(error)})
    except (KeyError, TypeError):
        return fail({"code": "io_error", "message": "Mast returned a reply without result or error"})
    except ValueError as error:
        # 보내지 못했거나 회신을 읽지 못한 실패는 io_error 다. 계약 목록 밖의 CLI 전용 코드는 만들지 않는다.
        code = "too_large" if str(error) in (TOO_LARGE_REPLY, TOO_LARGE_READ_REPLY) else "io_error"
        return fail({"code": code, "message": str(error)})
    if reading:
        return write_read_lines(data)
    print(json.dumps(result, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
