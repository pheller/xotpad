"""Websockify token plugin that allows dynamic host:port targets."""


class TokenPlugin(object):
    """Token plugin that parses tokens as host:port pairs."""

    def __init__(self, token_source):
        """Initialize token plugin with token source (ignored)."""
        self.token_source = token_source

    def lookup(self, token):
        """Parse token as host:port and return target.

        Args:
            token: String in format "host:port"

        Returns:
            List [host, port] if valid, None otherwise
        """
        if ":" in token:
            parts = token.split(":")
            if len(parts) == 2:
                host, port = parts
                try:
                    port = int(port)
                    return [host, port]
                except ValueError:
                    pass
        return None
