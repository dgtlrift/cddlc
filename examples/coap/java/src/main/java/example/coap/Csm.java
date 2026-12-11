package example.coap;

import java.net.InetSocketAddress;
import java.net.SocketAddress;

import javax.net.ssl.SSLContext;

import io.netty.buffer.Unpooled;
import io.netty.channel.Channel;
import io.netty.channel.ChannelHandlerContext;
import io.netty.channel.ChannelInboundHandlerAdapter;

import org.eclipse.californium.elements.config.Configuration;
import org.eclipse.californium.elements.tcp.netty.TcpClientConnector;
import org.eclipse.californium.elements.tcp.netty.TcpServerConnector;
import org.eclipse.californium.elements.tcp.netty.TlsClientConnector;
import org.eclipse.californium.elements.tcp.netty.TlsServerConnector;

/**
 * Californium's TCP and TLS connectors with a Capabilities and Settings
 * Message (CSM) as each connection's first message.
 *
 * <p>RFC 8323 §5.3: both ends of a CoAP over TCP or TLS connection MUST send a
 * CSM first, and an endpoint treats a missing one as a connection error.
 * Californium 3.14 doesn't send one; a stack that checks (aiocoap does) aborts
 * the connection. Californium ignores the CSM it receives, so these subclasses
 * only need to send one: an empty CSM, which keeps every setting at its
 * default (a 1152-byte maximum message, no block-wise transfer).
 */
final class Csm {
    /** Length 0, token length 0 (one byte), then the code 7.01 (CSM): no options, no payload. */
    private static final byte[] EMPTY_CSM = {0x00, (byte) 0xe1};

    private Csm() {}

    /** Writes the CSM when the connection is up, before anything Californium sends. */
    private static void sendFirst(Channel ch) {
        ch.pipeline().addLast("cddlc-csm", new ChannelInboundHandlerAdapter() {
            @Override
            public void channelActive(ChannelHandlerContext ctx) throws Exception {
                ctx.writeAndFlush(Unpooled.wrappedBuffer(EMPTY_CSM));
                ctx.pipeline().remove(this);
                super.channelActive(ctx);
            }
        });
    }

    static final class TcpServer extends TcpServerConnector {
        TcpServer(InetSocketAddress address, Configuration config) {
            super(address, config);
        }

        @Override
        protected void onNewChannelCreated(Channel ch) {
            super.onNewChannelCreated(ch);
            sendFirst(ch);
        }
    }

    static final class TlsServer extends TlsServerConnector {
        TlsServer(SSLContext ssl, InetSocketAddress address, Configuration config) {
            super(ssl, address, config);
        }

        @Override
        protected void onNewChannelCreated(Channel ch) {
            super.onNewChannelCreated(ch);
            sendFirst(ch);
        }
    }

    static final class TcpClient extends TcpClientConnector {
        TcpClient(Configuration config) {
            super(config);
        }

        @Override
        protected void onNewChannelCreated(SocketAddress remote, Channel ch) {
            super.onNewChannelCreated(remote, ch);
            sendFirst(ch);
        }
    }

    static final class TlsClient extends TlsClientConnector {
        TlsClient(SSLContext ssl, Configuration config) {
            super(ssl, config);
        }

        @Override
        protected void onNewChannelCreated(SocketAddress remote, Channel ch) {
            super.onNewChannelCreated(remote, ch);
            sendFirst(ch);
        }
    }
}
