#!/usr/bin/python3
"""Synthetic stream-json peer. Invoked only with an isolated HOME and PATH."""
import json, os, signal, subprocess, sys, time

def send(**v):
    print(json.dumps(v),flush=True)

def read():
    return json.loads(input())

def ack(req, **body):
    send(type="control_response",response=dict(subtype="success",request_id=req["request_id"],response=body))

def prompt(key, tool="Bash", **params):
    send(type="control_request",request_id=key,request=dict(subtype="can_use_tool",tool_name=tool,tool_use_id="use-"+key,input=params))

def answer(key, **expected):
    msg = read()
    assert msg == dict(type="control_response",response=dict(subtype="success",request_id=key,response=dict(toolUseID="use-"+key,**expected)))
    send(type="user",message=dict(content=[dict(type="tool_result",tool_use_id="use-"+key)]))

def say(mid, text):
    send(type="assistant",uuid=mid+"-final",parent_tool_use_id=None,message=dict(id=mid,content=[dict(type="text",text=text)]))

def delta(mid, text, start=False):
    if start:
        send(type="stream_event",parent_tool_use_id=None,event=dict(type="message_start",message=dict(id=mid)))
    send(type="stream_event",parent_tool_use_id=None,event=dict(type="content_block_delta",index=0,delta=dict(type="text_delta",text=text)))

def decision():
    """The next permission answer; what it said is kept for the journey to check."""
    msg = read()
    assert msg["type"]=="control_response"
    body = msg["response"]["response"]
    with open(os.path.join(os.environ["HOME"],"chat-log"),"a") as log:
        print(json.dumps(dict(body,request=msg["response"]["request_id"])),file=log,flush=True)
    return body

def chat():
    """The golden journey's CLI: the words of a message choose what the turn does."""
    if "--version" in sys.argv:
        print("2.1.400 (Claude Code)")
        return
    assert "--input-format" in sys.argv
    signed_out = os.path.exists(os.path.join(os.environ["HOME"],".fake-signed-out"))
    ack(read(),account=dict(tokenSource="none" if signed_out else "oauth"))
    if signed_out:
        return
    # The journey checks that closing the tab ends this process.
    with open(os.path.join(os.environ["HOME"],"chat-pid"),"w") as f:
        print(os.getpid(),file=f)
    turn = 0
    for line in sys.stdin:
        msg = json.loads(line)
        if msg["type"]=="control_request":
            ack(msg)
            continue
        assert msg["type"]=="user"
        send(type="user",isReplay=True,uuid=msg["uuid"],session_id=msg["session_id"],parent_tool_use_id=None,message=msg["message"])
        turn += 1
        mid = "%s-%d" % (msg["uuid"], turn)
        words = msg["message"]["content"][0]["text"]
        for block in msg["message"]["content"][1:]:
            with open(os.path.join(os.environ["HOME"],"chat-log"),"a") as log:
                print(json.dumps(dict(image=block["source"]["media_type"],data=block["source"]["data"])),file=log)
        if words.startswith("fill "):
            # Items for the measurements: one assistant message each.
            for n in range(int(words.split()[1])):
                say("%s-%d" % (mid, n), "Message %d of a long chat, with `code` and a [link](http://a.test)." % n)
        elif words == "flood":
            # 500 small tokens a second, as fast models stream.
            delta(mid, "Start. ", start=True)
            full, begin = "Start. ", time.monotonic()
            for n in range(3000):
                chunk = "word%d " % n + ("\n\n" if n % 40 == 39 else "")
                delta(mid, chunk)
                full += chunk
                time.sleep(max(0, begin + (n+1)/500 - time.monotonic()))
            say(mid, full)
        elif "stream" in words:
            first = "## Plan\n\nFirst part of the answer.\n\n"
            rest = "```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n- one\n- two\n"
            delta(mid, first, start=True)
            # Held until the journey has seen the partial answer.
            gate = os.path.join(os.environ["HOME"],"chat-go")
            while not os.path.exists(gate):
                time.sleep(0.02)
            delta(mid, rest)
            say(mid, first+rest)
            send(type="assistant",uuid=mid+"-tool",parent_tool_use_id=None,message=dict(id=mid+"t",content=[dict(type="tool_use",id="t1",name="Bash",input=dict(command="ls src"))]))
            send(type="user",parent_tool_use_id=None,message=dict(content=[dict(type="tool_result",tool_use_id="t1",content="index.ts")]))
        elif words == "twins":
            # Both are open before either is answered.
            for key, command in (("left","touch left.txt"),("right","touch right.txt")):
                prompt(mid+key, command=command)
            decision()
            decision()
            say(mid, "Both are answered.")
        elif words == "longask":
            prompt(mid, command="\n".join("echo line %d" % n for n in range(100)))
            decision()
            say(mid, "The long one is answered.")
        elif "ask" in words:
            for key, command in (("one","touch allowed.txt"),("two","rm -rf build")):
                call = dict(type="tool_use",id="use-"+mid+key,name="Bash",input=dict(command=command))
                send(type="assistant",uuid=mid+key,parent_tool_use_id=None,message=dict(id=mid+key,content=[call]))
                prompt(mid+key, command=command)
                body = decision()
                send(type="user",parent_tool_use_id=None,message=dict(content=[dict(type="tool_result",tool_use_id="use-"+mid+key,content=body["behavior"])]))
            questions=[dict(header="Colour",question="Which colour?",options=[dict(label="Red"),dict(label="Blue",description="The calm one")])]
            prompt(mid+"q","AskUserQuestion",questions=questions)
            decision()
            say(mid, "All asks are done.")
        elif "wait" in words:
            delta(mid, "Working on it until you stop me.", start=True)
            request = read()
            assert request["request"]==dict(subtype="interrupt")
            ack(request)
            send(type="result",subtype="error_during_execution",terminal_reason="aborted_streaming",is_error=False,duration_ms=900)
            continue
        else:
            say(mid, "Again after the restart.")
        send(type="result",subtype="success",duration_ms=1200)

# The app starts this file without the test's environment; a file in HOME selects the mode.
if os.path.exists(os.path.join(os.environ.get("HOME",""),".fake-chat")):
    chat()
    sys.exit(0)

assert os.getcwd() == os.path.realpath(os.environ["HOME"])
assert os.environ["CLAUDE_CODE_ENTRYPOINT"] == "orca"
assert "CLAUDE_CONFIG_DIR" not in os.environ
assert sys.argv[1:6] == ["--output-format","stream-json","--verbose","--input-format","stream-json"]
for flag in ["--permission-prompt-tool=stdio","--setting-sources=user,project,local","--permission-mode=default","--include-partial-messages","--replay-user-messages"]:
    assert flag in sys.argv
scenario = os.environ["FAKE_SCENARIO"]

if scenario=="old":
    sys.stderr.write("x"*100000+"unknown option '--input-format'")
    sys.exit(1)
if scenario=="startup":
    sys.exit(1)
init=read()
assert init["request"]==dict(subtype="initialize",supportedDialogKinds=[])
if scenario=="auth":
    ack(init,account=dict(tokenSource="none",apiKeySource="none"))
    sys.exit(1)
if scenario=="tree":
    signal.signal(signal.SIGTERM,signal.SIG_IGN)
    child=subprocess.Popen([sys.executable,"-c","import signal; signal.signal(signal.SIGTERM,signal.SIG_IGN); print('ready',flush=True); signal.pause()"],stdout=subprocess.PIPE,start_new_session=True)
    assert child.stdout.readline()==b"ready\n"
    with open("pids","w") as f:
        print(os.getpid(),child.pid,file=f)
ack(init)
if scenario in ("idle","tree"):
    while True:
        signal.pause()
msg=read()
assert msg["type"]=="user" and msg["parent_tool_use_id"] is None
if scenario=="rpc":
    send(type="user",isReplay=True,uuid=msg["uuid"],session_id=msg["session_id"],parent_tool_use_id=None,message=msg["message"])
    for i in range(3000):
        send(type="system",subtype="notice",n=i,pad="y"*2000)
    prompt("ask",command="original")
    answer("ask",behavior="allow",updatedInput=dict(command="original"))
    send(type="result",subtype="success")
    sys.stdin.read()
    sys.exit(0)
if scenario=="resume":
    assert "--resume="+msg["session_id"] in sys.argv
    assert not any(x.startswith("--session-id=") for x in sys.argv)
    assert msg["message"]["content"]==[dict(type="text",text="test"),dict(type="image",source=dict(type="base64",media_type="image/png",data="AQI="))]
    for request in [dict(subtype="set_model",model="new"),dict(subtype="set_permission_mode",mode="acceptEdits")]:
        r=read()
        assert r["request"]==request
        ack(r)
    assert "priority" not in read()
    assert read()["priority"]=="now"
    send(type="system",subtype="init",claude_code_version="2.1.339")
    send(type="system",subtype="status",status="compacting")
    assert read()["priority"]=="next"
else:
    assert "--session-id="+msg["session_id"] in sys.argv
    if scenario=="permissions":
        send(type="control_request",request_id="form",request=dict(subtype="elicitation"))
        assert read()["response"]["response"]=={"action":"decline"}
    prompt("first",command="original")
    if scenario=="crash":
        prompt("unanswered")
        msg=read()
        assert msg["response"]["request_id"]=="first"
        assert msg["response"]["response"]["behavior"]=="deny"
        os._exit(17)
    if scenario=="interrupt":
        r=read()
        assert r["request"]==dict(subtype="interrupt")
        ack(r)
    if scenario=="permissions":
        answer("first",behavior="allow",updatedInput=dict(command="original"))
        prompt("edit",command="before")
        answer("edit",behavior="allow",updatedInput=dict(command="after"))
        prompt("deny")
        answer("deny",behavior="deny",message="stop")
        questions=[dict(question="Pick"),dict(question="Many",multiSelect=True)]
        prompt("ask","AskUserQuestion",questions=questions)
        answer("ask",behavior="allow",updatedInput=dict(questions=questions,answers={"Pick":"a","Many":["b","c"]}))
        prompt("cancel")
        send(type="control_cancel_request",request_id="cancel")
        prompt("large",data="x"*8388608)
        assert read()=={"type":"control_response","response":{"subtype":"error","request_id":"large","error":"Request refused"}}
        prompt("unshowable",data="x"*1100000)
        assert read()=={"type":"control_response","response":{"subtype":"error","request_id":"unshowable","error":"Request refused"}}
        prompt("lost")
        r=read()
        assert r["request"]==dict(subtype="interrupt")
        ack(r)
send(type="result",subtype="success")
for line in sys.stdin:
    raise AssertionError("unexpected answer")
