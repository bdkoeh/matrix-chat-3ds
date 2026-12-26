# matrix-nio (an independent Matrix client library, Python, using libolm) for the core's
# interoperability tests. Built and run by tools/test-core.sh.
FROM python:3.12-slim-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends build-essential cmake libolm-dev \
    && rm -rf /var/lib/apt/lists/* \
    && pip install --no-cache-dir "matrix-nio[e2e]==0.25.2"
COPY bot.py /bot.py
CMD ["python", "-u", "/bot.py"]
