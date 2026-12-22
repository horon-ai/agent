"""Start and stop a private instance with the Python SDK: live_launch.py <horon-agent binary>."""

import asyncio
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../packages/sdk/python/src"))
from horon_agent_sdk import HoronAgentClient, LaunchOptions


async def main(binary: str) -> None:
    client = await HoronAgentClient.launch(LaunchOptions(binary=binary, inherit_logins=False))
    home = client.instance_home
    assert home and os.path.isdir(home), "a running instance has a home"
    session = await client.create_session(os.getcwd())
    assert session["session_id"], session
    await client.close()
    assert not os.path.exists(home), f"{home} is left behind"
    print("the Python SDK started and stopped an instance")


asyncio.run(main(os.path.abspath(sys.argv[1])))
