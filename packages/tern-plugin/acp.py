"""Run Horon's ACP readiness check before handing the first model list to Tern."""

import json
import os
import subprocess
import sys
import threading


def initialize(agent):
    # Tern sends initialize first. Hold its response until the configured provider
    # has been probed, so the daemon can populate its initially lazy model catalog.
    request = sys.stdin.buffer.raw.readline()
    if not request:
        return
    agent.stdin.write(request)
    agent.stdin.flush()
    response = agent.stdout.readline()
    if not response:
        return
    result = json.loads(response).get('result', {})
    if result.get('protocolVersion') == 1 and any(
        method['id'] == 'horon-agent-credentials' for method in result.get('authMethods', [])
    ):
        # Horon's authenticate checks existing credentials. It cannot start a login,
        # approve a tool, create a saved session or send a prompt to the provider.
        probe = {'jsonrpc': '2.0', 'id': 'horon-ready', 'method': 'authenticate',
                 'params': {'methodId': 'horon-agent-credentials'}}
        agent.stdin.write(json.dumps(probe).encode() + b'\n')
        agent.stdin.flush()
        for frame in agent.stdout:
            if json.loads(frame).get('id') == probe['id']:
                break
            sys.stdout.buffer.write(frame)
    sys.stdout.buffer.write(response)
    sys.stdout.buffer.flush()


def send_input(stream):
    try:
        with stream:
            while chunk := os.read(0, 65536):
                stream.write(chunk)
                stream.flush()
    except BrokenPipeError:
        return


def main():
    with subprocess.Popen(['horon', 'acp', *sys.argv[1:]], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as agent:
        try:
            initialize(agent)
            threading.Thread(target=send_input, args=(agent.stdin,), daemon=True).start()
            while chunk := agent.stdout.read1(65536):
                sys.stdout.buffer.write(chunk)
                sys.stdout.buffer.flush()
        except (BrokenPipeError, KeyboardInterrupt):
            agent.terminate()
        return agent.wait()


if __name__ == '__main__':
    sys.exit(main())
