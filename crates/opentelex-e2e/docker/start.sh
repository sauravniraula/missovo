#!/bin/sh
set -e

if [ "$1" = configure ]; then
    postconf -e \
        maillog_file=/dev/stdout \
        myhostname=mail.opentelex.test \
        mydestination= \
        inet_protocols=ipv4 \
        virtual_mailbox_domains=opentelex.test \
        virtual_transport=lmtp:unix:private/dovecot-lmtp \
        message_size_limit=30000000 \
        virtual_mailbox_limit=0 \
        mailbox_size_limit=0 \
        smtpd_sasl_auth_enable=yes \
        smtpd_sasl_type=dovecot \
        smtpd_sasl_path=private/auth \
        smtpd_tls_security_level=may \
        smtpd_tls_cert_file=/etc/ssl/mail.crt \
        smtpd_tls_key_file=/etc/ssl/mail.key
    # Nothing may leave the machine: other domains are refused even after
    # signing in, and there is no transport that could carry them.
    postconf -e \
        "smtpd_relay_restrictions=reject_unauth_destination" \
        "smtpd_recipient_restrictions=reject_unauth_destination, check_recipient_access regexp:/etc/postfix/recipients, permit_sasl_authenticated, reject" \
        "default_transport=error:5.7.1 this test server does not relay"
    postconf -Me "submission/inet=submission inet n - n - - smtpd"
    postconf -Me "submissions/inet=submissions inet n - n - - smtpd"
    postconf -Pe "submissions/inet/smtpd_tls_wrappermode=yes"
    postconf -MX smtp/inet
    exit
fi

rm -f /run/dovecot/master.pid /var/spool/postfix/pid/master.pid
postfix start
exec dovecot -F
