-- TODO: сменить ::= на знак из bison'а и сделать "a | b" вместо "| a | b"
-- Дела помечены RTM

{-

    "any-lint.linters": [
        {
            "name": "test",
            "binPath": "bash",
            "args": [
                "-c",
                "set -e; set -o pipefail; timeout 20 /home/user/astlf-0.0.2/main2.d/run \"$1\" | tee /tmp/test-out; echo \"$1:1:1-1:1:OK\"",
                "dummy",
                "${file}"
            ],
            "condition": "$.fileBasename.endsWith('.test')",
            "on": ["save"],
            "diagnostic": {
                "output": "stdout",
                "type": "lines",
                "format": "${file}:${startLine}:${startColumn}-${endLine}:${endColumn}:${message}",
                "lineZeroBased": false,
                "columnZeroBased": false,
                "columnCharacterBased": true,
                "endColumnInclusive": true
            }
        },

-}

-- <ghc2021+->
{-# LANGUAGE Haskell2010 #-}
{-# LANGUAGE EmptyCase, PostfixOperators, TupleSections, NamedFieldPuns, BangPatterns, BinaryLiterals, HexFloatLiterals, NumericUnderscores, GADTSyntax, RankNTypes, TypeApplications, PolyKinds, ExistentialQuantification, TypeOperators, ConstraintKinds, ExplicitForAll, KindSignatures, NamedWildCards, ScopedTypeVariables, FlexibleContexts, FlexibleInstances, MultiParamTypeClasses, ConstrainedClassMethods, InstanceSigs, TypeSynonymInstances, DeriveDataTypeable, DeriveFoldable, DeriveFunctor, DeriveTraversable, StandaloneDeriving, EmptyDataDeriving, DeriveLift, DeriveGeneric #-}
-- Deleted GeneralisedNewtypeDeriving, because it is not compatible with Safe
-- Deleted ImportQualifiedPost, StandaloneKindSignatures, because they are not supported in ghc 8.8.1
{-# LANGUAGE MonoLocalBinds #-}
-- </ghc2021+->

{-# LANGUAGE LambdaCase #-}
{-# LANGUAGE Arrows #-}

import Language.Lexer.Applicative(Lexer, longest, longestShortest, whitespace, runLexer, streamToEitherList, LexicalError(..))
import qualified Language.Lexer.Applicative
import Text.Regex.Applicative(string, psym, anySym)
import ParserUnbiasedChoiceMonadEmbedding(ArrowProd, msym, sym, lift, arrowRule, arrowParser, loc, showLoc, positionToLoc)
import Control.Applicative(many, some, (<|>), optional)
import Control.Monad(when)
import Data.Loc(L(..), Loc, (<-->), Pos(..))
import System.Environment(getArgs)
import System.Exit(exitFailure)
import qualified Kleene.ERE
import Lex(lexer, Symbol(..), contextFree, Token(..))
import qualified Data.Map.Strict as Data.Map
import Data.List(dropWhileEnd, find)
import Data.Functor((<&>))
import Control.Arrow(returnA)
import Data.Traversable(for)
import Data.Void(Void)
import Text.Earley(fullParses, Report(..))
import Data.Maybe(fromJust)

data OuterToken = KKeywords | TString String | KNode | KGrammar | TProduction | TPipe | TLBrakk | TRBrakk | TSemicolon | TImplies | KParens | KStart | KPostulateRule deriving (Eq, Ord, Show)

-- внутренний и внешний лексеры неправильные: "xx" не должно парситься как "x" "x"

outerLexer :: Lexer OuterToken
outerLexer = mconcat [
    Language.Lexer.Applicative.token $ longest $
      (string "keywords" *> pure KKeywords) <|>
      (string "node" *> pure KNode) <|>
      (string "grammar" *> pure KGrammar) <|>
      (string "parens" *> pure KParens) <|>
      (string "start" *> pure KStart) <|>
      (string "postulate_rule" *> pure KPostulateRule) <|>
      (string "\"" *> (TString <$> many (psym (/= '"'))) <* string "\"") <|>
      (string "::=" *> pure TProduction) <|>
      (string "|" *> pure TPipe) <|>
      (string "[|" *> pure TLBrakk) <|>
      (string "|]" *> pure TRBrakk) <|>
      (string ";" *> pure TSemicolon) <|>
      (string "==>" *> pure TImplies),
    whitespace $ longest $ string " " <|> string "\n",
    whitespace $ longest $ string "%" *> many (psym (/= '\n')),
    whitespace $ longestShortest (string "(*") (\_ -> many anySym *> string "*)")
  ]

outerString :: Monad m => ArrowProd r e OuterToken m () String
outerString = msym $ \case {
  TString s -> Just s;
  _ -> Nothing;
}

myFromList :: Ord k => [(k, a)] -> Maybe (Data.Map.Map k a)
myFromList l = let m = Data.Map.fromList l in if Data.Map.size m == length l then Just m else Nothing

data GenInnerToken = GIKeyword String | GINode String deriving (Eq, Ord, Show)

main :: IO ()
main = do {
  args <- getArgs;
  when (length args /= 1) $ do {
    putStrLn "Usage: <prog> FILE";
    exitFailure;
  };
  document <- readFile (head args);
  case streamToEitherList $ runLexer outerLexer (head args) document of {
    Left (LexicalError (Pos _ line col _)) -> do {
      putStrLn $ head args ++ ":" ++ show line ++ ":" ++ show col ++ "-" ++ show line ++ ":" ++ show col ++ ": lexer error";
      exitFailure;
    };
    Right tokens -> case fullParses (arrowParser $ arrowRule outerStart) tokens of {
      ([m], _) -> case m of {
        Left (l, e) -> do {
          putStrLn $ showLoc l ++ ": semantic error: " ++ e;
          exitFailure;
        };
        Right () -> pure ();
      };
      ([], Report pos _ _) -> do {
        putStrLn $ showLoc (positionToLoc tokens pos) ++ ": no parse";
        exitFailure;
      };
      (_, _) -> {- RTM -} putStrLn "Amb.";
    };
  };
}

-- RTM: запоминать варнинги
outerStart :: ArrowProd r e OuterToken (Either (Loc, String)) () ()
outerStart = proc () -> do {
  _ <- sym KKeywords -< ();
  L keywordsL keywords <- loc $ many outerString -< ();
  concRegexes <- lift -< maybe (Left (keywordsL, "duplicate keywords")) Right $ myFromList $ map (\k -> (k, Kleene.ERE.string k)) keywords;
  (concInnerLexParse, concInnerLexPrint) <- lift -< case lexer ' ' (Kleene.ERE.string " ") concRegexes of {
    Left err -> Left (keywordsL, "cannot construct reversible lexer for concrete inner language using this keywords: " ++ show err);
    Right res -> Right res;
  };
  -- RTM: запретить ноль нод? нетерминалов?
  L nodesL nodes <- loc $ many $ sym KNode *> some outerString -< ();
  genRegexes <- lift -< maybe (Left (nodesL, "duplicate nodes")) Right $ myFromList $ map (\k -> (GIKeyword k, Kleene.ERE.string k)) keywords ++ map (\n -> (GINode n, Kleene.ERE.string n)) (concat nodes);
  (genInnerLexParse, genInnerLexPrint) <- lift -< case lexer ' ' (Kleene.ERE.string " ") genRegexes of {
    Left err -> Left (keywordsL <--> nodesL, "cannot construct reversible lexer for generic inner language using this keywords and node names: " ++ show err);
    Right res -> Right res;
  };
  () <- lift -< when (any (\x -> last x `elem` ['0'..'9']) (keywords ++ concat nodes)) $ Left (keywordsL <--> nodesL, "keyword or node name ends with digit");
  _ <- sym KStart -< ();
  start <- outerString -< ();
  _ <- sym KGrammar -< ();
  L rawGrammarL rawGrammar <- (|loc (|many (do {
    L ntL nt <- loc $ outerString -< ();
    let {
      notNum = dropWhileEnd (`elem` ['0'..'9']) nt;
    };
    () <- lift -< when (notNum `notElem` map head nodes) $ Left (ntL, "nonterminal's name is not \"existing node name + number\"");
    _ <- sym TProduction -< ();
    L prodsL prods <- loc $ some $ sym TPipe *> ((,) <$> optional (sym KParens) <*> many outerString) -< ();
    let {
      stringToSymbol s = if s `elem` keywords then E s else N s;
    };
    prodMap <- lift -< maybe (Left (prodsL, "more than 1 paren in one nonterminal")) Right $ myFromList $ zip [0 :: Int ..] prods <&> \case {
      (_, (Just _, prod)) -> (Nothing, map stringToSymbol prod);
      (i, (Nothing, prod)) -> (Just (nt, i), map stringToSymbol prod);
    };
    returnA -< (notNum, [(nt, prodMap)]);
  })|)|);
  concInnerGrammar <- lift -< for (Data.Map.fromListWith (++) rawGrammar) $ \nodeNTs -> maybe (Left (rawGrammarL, "duplicate nonterminal")) Right $ myFromList nodeNTs;
  let {
    genInnerGrammar = flip Data.Map.mapWithKey concInnerGrammar $ \node nodeNTs -> let {
      newNodeNTs = flip Data.Map.map nodeNTs $ Data.Map.mapKeys $ \case {
        Nothing -> Nothing;
        Just prodId -> Just $ Just prodId;
      };
      -- Выбираем первый попавшийся nt
      ((nt, prods), rest) = Data.Map.deleteFindMax newNodeNTs;
    } in Data.Map.insert nt (Data.Map.insert (Just Nothing) [P node] prods) rest;
  };

  -- 10 - вроде нормально, но подтормаживает, т. е. больше 10 нельзя
  -- RTM: временно поставил 3
  (concInnerCFGParse, concInnerCFGPrint) <- lift -< case contextFree concInnerGrammar (\case {} :: Void -> String) start 3 of {
    Left err -> Left (rawGrammarL, "cannot construct reversible context free parser for concrete inner language using this grammar: " ++ show err);
    Right res -> Right res;
  };
  (genInnerCFGParse, genInnerCFGPrint) <- lift -< case contextFree genInnerGrammar (\token -> head $ fromJust $ find (token `elem`) nodes) start 3 of {
    Left err -> Left (rawGrammarL, "cannot construct reversible context free parser for generic inner language using this grammar: " ++ show err ++ " (it seems this should never happen)");
    Right res -> Right res;
  };
  rules <- (|many (do {
    let {
      processGenInner (L strL str) = case genInnerLexParse str of {
        Nothing -> Left (strL, "inner lexer error");
        Just tokens -> case genInnerCFGParse $ map (\case { GIKeyword k -> Empty k; GINode n -> Payload n; } . fst) tokens of {
          [] -> Left (strL, "inner parser: no parse");
          [x] -> Right x;
          _ -> Left (strL, "inner parser: ambiguity");
        };
      };
    };
    _ <- sym KPostulateRule -< ();
    premises <- (returnA -< []) <|> do {
      _ <- sym TLBrakk -< ();
      rawPremise1 <- loc outerString -< ();
      premise1 <- lift -< processGenInner rawPremise1;
      restPremises <- (|many (do {
        _ <- sym TSemicolon -< ();
        rawPremise <- loc outerString -< ();
        lift -< processGenInner rawPremise;
      })|);
      _ <- sym TRBrakk -< ();
      _ <- sym TImplies -< ();
      returnA -< premise1:restPremises;
    };
    rawConclusion <- loc outerString -< ();
    conclusion <- lift -< processGenInner rawConclusion;
    returnA -< (premises, conclusion);
  })|);
  returnA -< ();
}
