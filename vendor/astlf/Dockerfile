FROM debian:bullseye

RUN export DEBIAN_FRONTEND=noninteractive && apt-get update && apt-get install -y apt-utils && \
  \
  $(: "ghcup 2021-04-17 велел установить эти пакеты, если запустить его на bullseye. Убрал libffi6, т. к. apt его не находит") \
  apt-get install -y build-essential curl libffi-dev libgmp-dev libgmp10 libncurses-dev libncurses5 libtinfo5

RUN mkdir -p /root/.ghcup/bin
RUN curl https://downloads.haskell.org/~ghcup/x86_64-linux-ghcup > /root/.ghcup/bin/ghcup
RUN chmod +x /root/.ghcup/bin/ghcup
ENV PATH "/root/.cabal/bin:/root/.ghcup/bin:$PATH"
RUN ghcup upgrade
RUN ghcup install ghc 8.10.4
RUN ghcup set ghc 8.10.4
RUN ghcup install cabal
ENV LC_ALL C.UTF-8
RUN apt-get install -y less nano mc whiptail locales man-db curl wget procps
RUN printf '%s\n' 'PS1='\''\[\033[1;31m\]\w\$\[\033[0m\] '\''' > ~/.bashrc
RUN printf '%s\n' ':set prompt "-- >>> "' > ~/.ghci
RUN cabal v2-update && cabal v2-install --lib kleene lattices regex-applicative doctest QuickCheck deepseq Earley lexer-applicative srcloc hlint check-cfg-ambiguity parser-unbiased-choice-monad-embedding
COPY Lex.hs .
COPY Main.hs .
RUN ghc Main.hs
COPY o.test .
RUN ./Main o.test
