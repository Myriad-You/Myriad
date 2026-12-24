# Mneme Embedding, Myriad's memory recall model, on the host's CPU (docs/deployment/MNEME.md).
# The image holds code only; the weights are downloaded once into the /weights volume and checked by sha256.
FROM python:3.12-slim-bookworm@sha256:44cf1793efa7c7a476bb0f2cff81443f4a072c90c1cb127e2924933daa3e8c64
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 PIP_NO_CACHE_DIR=1 PIP_DISABLE_PIP_VERSION_CHECK=1 \
    HF_HUB_DISABLE_TELEMETRY=1 HF_HOME=/weights/.hf
COPY docker/mneme/requirements.txt /opt/mneme/requirements.txt
RUN pip install --index-url https://download.pytorch.org/whl/cpu torch==2.14.1 torchvision==0.29.2 \
    && pip install -r /opt/mneme/requirements.txt \
    && mkdir -p /weights && chown 65534:65534 /weights
COPY docker/mneme/server.py docker/mneme/selfcheck.json /opt/mneme/
USER 65534:65534
EXPOSE 1107
HEALTHCHECK --interval=30s --timeout=3s --start-period=30m --retries=3 \
    CMD ["python", "-c", "import urllib.request; urllib.request.urlopen('http://127.0.0.1:1107/health', timeout=2)"]
ENTRYPOINT ["python", "-I", "/opt/mneme/server.py"]
